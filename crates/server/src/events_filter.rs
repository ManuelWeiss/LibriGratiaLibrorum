//! SSE per-subscriber filtering (fail closed, plan section 7).

/// Delivery decision + payload hygiene for one outbox row. `Some` is the
/// single-line JSON to forward as SSE `data`; `None` suppresses the row
/// for this subscriber (never an error to the stream).
pub(crate) async fn filtered_payload(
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
        "shelf.created" | "shelf.renamed" | "shelf.removed" | "shelf.book_added"
        | "shelf.book_removed" => {
            // Shelves are own-only (the stored `shared` flag grants
            // nothing — no shelf-share table), so only the shelf owner
            // receives these; even an admin, who is never widened into
            // another user's shelves (same rule as the REST reads), is
            // suppressed. Pure payload check (`owner_user_id`), so
            // `shelf.removed` — where the row is already gone — still
            // reaches the owner and no DB lookup is needed. Fail closed
            // on a missing/malformed owner id.
            let owner = value.get("owner_user_id")?.as_i64()?;
            owner == user_id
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
