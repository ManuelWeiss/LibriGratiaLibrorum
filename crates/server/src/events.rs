//! SSE realtime (`GET /api/v1/events`) — stream wiring.
//!
//! Design, filtering rules and resync semantics are documented in
//! [`crate::events_filter`].

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::time::{Duration, Instant};

use crate::errors::{internal_error, sse_capacity_response};
use crate::events_filter::filtered_payload;
use crate::session::authenticated_db;
use crate::state::AppState;

const EVENTS_POLL_MS: u64 = 250;
const EVENTS_HEARTBEAT_SECS: u64 = 15;
const EVENTS_MAX_LIFETIME_SECS: u64 = 30 * 60;
const EVENTS_BATCH_LIMIT: i64 = 100;
const EVENTS_MAX_BACKLOG: i64 = 1000;

pub(crate) fn parse_last_event_id(headers: &HeaderMap) -> Option<i64> {
    let raw = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())?
        .trim();
    let n: i64 = raw.parse().ok()?;
    if n < 0 { None } else { Some(n) }
}

use crate::channel_stream::ChannelStream;

#[utoipa::path(
    get,
    path = "/api/v1/events",
    tag = "events",
    description = "Server-Sent Events (`text/event-stream`): polled fan-out over the transactional outbox, filtered per subscriber so only events about books/collections the caller may read (and `shelf.*` events, which are owner-scoped) are delivered. Send `Last-Event-ID: <outbox id>` to replay recent events; without it (or with a stale id) only new events arrive and the client resyncs via REST. Heartbeat comments keep proxies alive; connections close after 30 minutes. Non-JSON stream — documented path, no JSON schema. Example frame: `id: 1 / event: book.metadata_edited / data: {\"book_uuid\":\"...\"}`.",
    responses(
        (status = 200, description = "Event stream", body = String, content_type = "text/event-stream", example = json!("id: 1\nevent: book.metadata_edited\ndata: {}\n\n")),
        (status = 401, description = "Authentication required", body = lgl_api::ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Too many live event streams (global / per-user SSE caps); retry after `Retry-After` seconds", body = lgl_api::ProblemDetails, content_type = "application/problem+json")
    )
)]
pub async fn events_stream(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (ctx, db) = match authenticated_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user_id = ctx.user_id;
    let is_admin = ctx.is_admin();
    // Cap live SSE streams before any DB work (head lookup included):
    // each held stream is one task polling the DB every 250 ms. The
    // reservation moves into the producer task and releases on every
    // exit path (see `SseGuard`); an over-cap request is refused
    // without incrementing either counter.
    let Some(stream_guard) = state.sse_try_acquire(user_id) else {
        return sse_capacity_response();
    };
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
        // Held for the task's whole lifetime: disconnects, lifetime
        // expiry, the disabled-user break, and send failures all drop
        // it here and release this stream's slot.
        let _stream_guard = stream_guard;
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
