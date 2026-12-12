//! Pure helpers: JSON-blob validation, merge provenance, progress file refs.

use crate::StorageError;

pub fn check_json_blob(raw: &str, max_bytes: usize) -> Result<(), StorageError> {
    if raw.len() > max_bytes {
        return Err(StorageError::Db("json blob too large".to_string()));
    }
    serde_json::from_str::<serde_json::Value>(raw)
        .map_err(|e| StorageError::Db(format!("invalid json: {e}")))?;
    Ok(())
}

/// Provenance envelope for a merge survivor: append `loser_uuids` to the
/// prior `merged_from` list (de-duplicated, prior order first, then the
/// new losers in the order supplied). Other keys in the prior object
/// (e.g. `split_from_uuid`) are preserved. A corrupt prior value is
/// replaced — provenance must never block a merge that has already
/// passed every authorization check.
pub fn provenance_with_merged_from(existing: &str, loser_uuids: &[String]) -> String {
    let mut obj = match serde_json::from_str::<serde_json::Value>(existing) {
        Ok(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    let mut merged: Vec<String> = obj
        .get("merged_from")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut seen: std::collections::HashSet<String> = merged.iter().cloned().collect();
    for uuid in loser_uuids {
        if seen.insert(uuid.clone()) {
            merged.push(uuid.clone());
        }
    }
    obj.insert("v".to_string(), serde_json::json!(1));
    obj.insert(
        "merged_from".to_string(),
        serde_json::Value::Array(merged.into_iter().map(serde_json::Value::String).collect()),
    );
    serde_json::Value::Object(obj).to_string()
}

/// Provenance envelope for a merge loser: add `merged_into_uuid`
/// (the survivor it was absorbed into), preserving any prior keys
/// (including a prior `merged_from` list from when the loser itself
/// was a survivor). A corrupt prior value is replaced, as in
/// [`provenance_with_merged_from`].
pub fn provenance_with_merged_into(existing: &str, survivor_uuid: &str) -> String {
    let mut obj = match serde_json::from_str::<serde_json::Value>(existing) {
        Ok(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    obj.insert("v".to_string(), serde_json::json!(1));
    obj.insert(
        "merged_into_uuid".to_string(),
        serde_json::Value::String(survivor_uuid.to_string()),
    );
    serde_json::Value::Object(obj).to_string()
}

/// File reference carried by a `user_book_state.progress_json` blob:
/// the top-level `file_id` (integer `book_files.id`) when present, else
/// the top-level `file_uuid` (string `book_files.uuid`).
/// `file_uuid` is the portable form (rowids are internal); both are
/// honoured so rows written against either spelling follow their file.
/// Anything else (missing key, wrong type, unparsable, non-object)
/// carries no file reference and must not move (fail closed).
pub fn progress_file_refs(progress_json: Option<&str>) -> (Option<i64>, Option<String>) {
    let Some(raw) = progress_json else {
        return (None, None);
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return (None, None);
    };
    let file_id = value.get("file_id").and_then(|v| v.as_i64());
    let file_uuid = value
        .get("file_uuid")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    (file_id, file_uuid)
}

// ---- row types ----
