//! SSE realtime (`GET /api/v1/events`) fed from the transactional
//! outbox.
//!
//! Design (plan §7 `SSE /events` row):
//! - Polling fan-out: the stream polls `outbox_since` (read-only — it
//!   never claims or acks; delivery state stays with the future
//!   dispatcher/webhooks slice). Each connection gets its own cursor,
//!   starting from `Last-Event-ID` when present and usable.
//! - `Last-Event-ID` semantics (resync): the header is the decimal
//!   outbox id the client last saw. When it parses and the backlog is
//!   small (≤1000 rows) the server replays events with `id > that`
//!   (filtered per subscriber) before going live. When it is absent,
//!   unparsable, or the backlog is larger than 1000, the server starts
//!   from the current head (no history) — SSE is a best-effort live
//!   notification, not a reliable log. Clients MUST resync via the REST
//!   list/detail reads on first connect and after any gap; reconnects
//!   should resend the last seen id. Connections close after 30 minutes
//!   (bounded lifetime) so clients reconnect and re-authenticate.
//! - Per-subscriber filtering (fail closed): every outbox row is checked
//!   against the subscriber's current rights at delivery time, so a
//!   `book.metadata_edited` for an invisible book is never delivered.
//!   Revocation and account disable take effect on the next event (and
//!   disable closes the stream on the next poll). Unknown topics are
//!   suppressed for everyone.
//! - Payload hygiene: forwarded payloads carry only ids/uuids/counts
//!   (never secrets, hashes, or paths). `file.moved` `from`/`to` paths
//!   are stripped; `books.bulk_edited` uuid lists are narrowed to the
//!   uuids the subscriber may read (suppressed when none remain).
//! - Heartbeat: `: heartbeat` comments every 15s keep proxies alive.
//! - Webhooks are deliberately out of scope (later slice: HMAC,
//!   EgressGuard, retries).

use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::time::{Duration, Instant};

use crate::app::{AppState, authenticated_user, db_unavailable, internal_error};

const EVENTS_POLL_MS: u64 = 250;
const EVENTS_HEARTBEAT_SECS: u64 = 15;
const EVENTS_MAX_LIFETIME_SECS: u64 = 30 * 60;
const EVENTS_BATCH_LIMIT: i64 = 100;
const EVENTS_MAX_BACKLOG: i64 = 1000;

fn parse_last_event_id(headers: &HeaderMap) -> Option<i64> {
    let raw = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())?
        .trim();
    let n: i64 = raw.parse().ok()?;
    if n < 0 { None } else { Some(n) }
}

/// Delivery decision + payload hygiene for one outbox row. `Some` is the
/// single-line JSON to forward as SSE `data`; `None` suppresses the row
/// for this subscriber (never an error to the stream).
async fn filtered_payload(
    db: &lgl_storage::Db,
    user_id: i64,
    is_admin: bool,
    topic: &str,
    payload_json: &str,
) -> Option<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(payload_json) else {
        tracing::warn!(topic, "outbox payload is not JSON; event suppressed");
        return None;
    };
    let visible = match topic {
        "book.metadata_edited" => {
            let uuid = value.get("book_uuid")?.as_str()?;
            db.visible_book_detail(user_id, is_admin, uuid)
                .await
                .ok()?
                .is_some()
        }
        "books.bulk_edited" => {
            let list = value.get("book_uuids")?.as_array()?;
            let mut kept = Vec::new();
            for item in list {
                let Some(uuid) = item.as_str() else {
                    continue;
                };
                let is_visible = db
                    .visible_book_detail(user_id, is_admin, uuid)
                    .await
                    .ok()?
                    .is_some();
                if is_visible {
                    kept.push(uuid.to_string());
                }
            }
            if kept.is_empty() {
                return None;
            }
            // Narrowed payload: only visible uuids (+ fields/actor).
            let mut out = serde_json::Map::new();
            out.insert(
                "book_uuids".to_string(),
                serde_json::Value::Array(kept.into_iter().map(serde_json::Value::String).collect()),
            );
            if let Some(fields) = value.get("fields") {
                out.insert("fields".to_string(), fields.clone());
            }
            if let Some(by) = value.get("by_user_id") {
                out.insert("by_user_id".to_string(), by.clone());
            }
            return Some(serde_json::Value::Object(out).to_string());
        }
        "book.merged" => {
            // The losers are hidden post-merge, so their uuids cannot
            // be re-checked; only the survivor's visibility gates the
            // event, and `merged_from` is stripped (it would otherwise
            // leak absorbed uuids to a survivor-only reader).
            let uuid = value.get("survivor_uuid")?.as_str()?;
            let visible = db
                .visible_book_detail(user_id, is_admin, uuid)
                .await
                .ok()?
                .is_some();
            if !visible {
                return None;
            }
            let mut out = serde_json::Map::new();
            out.insert(
                "survivor_uuid".to_string(),
                serde_json::Value::String(uuid.to_string()),
            );
            if let Some(by) = value.get("by_user_id") {
                out.insert("by_user_id".to_string(), by.clone());
            }
            return Some(serde_json::Value::Object(out).to_string());
        }
        "book.split" => {
            // The new book is the existence-sensitive side. A reader of
            // the new book gets the full payload; a reader of only the
            // source gets a narrowed payload without the new uuid (no
            // new-book existence leak, same narrowing as bulk).
            let source_uuid = value.get("source_uuid")?.as_str()?;
            let new_uuid = value.get("new_book_uuid")?.as_str()?;
            let new_visible = db
                .visible_book_detail(user_id, is_admin, new_uuid)
                .await
                .ok()?
                .is_some();
            if new_visible {
                return Some(value.to_string());
            }
            let source_visible = db
                .visible_book_detail(user_id, is_admin, source_uuid)
                .await
                .ok()?
                .is_some();
            if !source_visible {
                return None;
            }
            let mut out = serde_json::Map::new();
            out.insert(
                "source_uuid".to_string(),
                serde_json::Value::String(source_uuid.to_string()),
            );
            if let Some(file_ids) = value.get("file_ids") {
                out.insert("file_ids".to_string(), file_ids.clone());
            }
            if let Some(by) = value.get("by_user_id") {
                out.insert("by_user_id".to_string(), by.clone());
            }
            return Some(serde_json::Value::Object(out).to_string());
        }
        "file.added" | "file.moved" | "file.missing" | "file.restored" | "file.changed" => {
            let file_id = value.get("file_id").and_then(|v| v.as_i64())?;
            db.file_subject_visible(user_id, is_admin, file_id)
                .await
                .ok()?
        }
        "book.created" => {
            let book_id = value.get("book_id").and_then(|v| v.as_i64())?;
            db.is_book_visible_by_id(user_id, is_admin, book_id)
                .await
                .ok()?
        }
        "scan.started" | "scan.finished" | "calibre.imported" => {
            let collection_id = value.get("collection_id").and_then(|v| v.as_i64())?;
            db.is_collection_readable(user_id, is_admin, collection_id)
                .await
                .ok()?
        }
        _ => {
            tracing::warn!(topic, "unknown outbox topic; event suppressed");
            return None;
        }
    };
    if !visible {
        return None;
    }
    // Hygiene: file events forward ids only (strip from/to paths).
    if topic.starts_with("file.") {
        let file_id = value.get("file_id").and_then(|v| v.as_i64()).unwrap_or(-1);
        let mut out = serde_json::Map::new();
        out.insert("file_id".to_string(), serde_json::json!(file_id));
        if let Some(book_id) = value.get("book_id") {
            out.insert("book_id".to_string(), book_id.clone());
        }
        return Some(serde_json::Value::Object(out).to_string());
    }
    Some(value.to_string())
}

struct ChannelStream {
    rx: tokio::sync::mpsc::Receiver<Result<Vec<u8>, std::convert::Infallible>>,
}

impl futures_core::Stream for ChannelStream {
    type Item = Result<Vec<u8>, std::convert::Infallible>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events",
    tag = "events",
    description = "Server-Sent Events (`text/event-stream`): polled fan-out over the transactional outbox, filtered per subscriber so only events about books/collections the caller may read are delivered. Send `Last-Event-ID: <outbox id>` to replay recent events; without it (or with a stale id) only new events arrive and the client resyncs via REST. Heartbeat comments keep proxies alive; connections close after 30 minutes. Non-JSON stream — documented path, no JSON schema. Example frame: `id: 1 / event: book.metadata_edited / data: {\"book_uuid\":\"...\"}`.",
    responses(
        (status = 200, description = "Event stream", body = String, content_type = "text/event-stream", example = json!("id: 1\nevent: book.metadata_edited\ndata: {}\n\n")),
        (status = 401, description = "Authentication required", body = lgl_api::ProblemDetails, content_type = "application/problem+json")
    )
)]
pub async fn events_stream(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db.clone(),
        None => return db_unavailable(),
    };
    let user_id = ctx.user_id;
    let is_admin = ctx.is_admin();
    let max_id = match db.outbox_max_id().await {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!(error = %e, "events head lookup failed");
            return internal_error();
        }
    };
    // Cheap `Last-Event-ID` honoring: replay small backlogs, otherwise
    // resync from the head and let the client refetch state via REST.
    let cursor = match parse_last_event_id(&headers) {
        Some(id) if max_id - id <= EVENTS_MAX_BACKLOG => id,
        _ => max_id,
    };

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::convert::Infallible>>(32);
    tokio::spawn(async move {
        let mut cursor = cursor;
        let started = Instant::now();
        let mut last_hb = Instant::now();
        loop {
            if tx.is_closed() {
                break;
            }
            if started.elapsed() > Duration::from_secs(EVENTS_MAX_LIFETIME_SECS) {
                break;
            }
            // Re-check account state on every poll so disable/delete
            // closes live streams (auth was checked at connect).
            match db.get_user(user_id).await {
                Ok(u) if u.disabled => break,
                Ok(_) => {}
                Err(_) => break,
            }
            match db.outbox_since(cursor, EVENTS_BATCH_LIMIT).await {
                Ok(rows) if !rows.is_empty() => {
                    for row in rows {
                        cursor = cursor.max(row.id);
                        let Some(data) =
                            filtered_payload(&db, user_id, is_admin, &row.topic, &row.payload_json)
                                .await
                        else {
                            continue;
                        };
                        let chunk =
                            format!("id: {}\nevent: {}\ndata: {}\n\n", row.id, row.topic, data);
                        if tx.send(Ok(chunk.into_bytes())).await.is_err() {
                            return;
                        }
                        last_hb = Instant::now();
                    }
                    continue;
                }
                Ok(_) => {
                    if last_hb.elapsed() >= Duration::from_secs(EVENTS_HEARTBEAT_SECS) {
                        if tx.send(Ok(b": heartbeat\n\n".to_vec())).await.is_err() {
                            return;
                        }
                        last_hb = Instant::now();
                    }
                    tokio::time::sleep(Duration::from_millis(EVENTS_POLL_MS)).await;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "events poll failed");
                    tokio::time::sleep(Duration::from_millis(EVENTS_POLL_MS)).await;
                }
            }
        }
    });

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    (
        StatusCode::OK,
        headers,
        Body::from_stream(ChannelStream { rx }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_event_id_parses_only_nonnegative_decimals() {
        let mut headers = HeaderMap::new();
        headers.insert("last-event-id", HeaderValue::from_static("42"));
        assert_eq!(parse_last_event_id(&headers), Some(42));
        headers.insert("last-event-id", HeaderValue::from_static("abc"));
        assert_eq!(parse_last_event_id(&headers), None);
        headers.insert("last-event-id", HeaderValue::from_static("-1"));
        assert_eq!(parse_last_event_id(&headers), None);
        headers.remove("last-event-id");
        assert_eq!(parse_last_event_id(&headers), None);
        headers.insert("last-event-id", HeaderValue::from_static("0"));
        assert_eq!(parse_last_event_id(&headers), Some(0));
    }
}
