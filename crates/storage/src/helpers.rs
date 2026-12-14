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

/// Typed reading position carried by a `user_book_state.progress_json`
/// blob (Phase 4 progress sync). The canonical envelope is
/// `{"v":1, ...}` with only the present keys: `file_id` (integer
/// `book_files.id`) + `file_uuid` (string `book_files.uuid`) as the
/// portable file annotation, `cfi` (EPUB CFI — also the Kobo locator
/// string), `percent` (0..=100 — KOReader `percent` and Kobo
/// `percentRead`), `page` (KOReader page number), and `position_hex`
/// (opaque KOReader/Kobo hex locator, stored verbatim). Parse is fail
/// closed: a corrupt or wrong-typed value reads as absent, never as
/// a guessed position.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProgressData {
    pub file_id: Option<i64>,
    pub file_uuid: Option<String>,
    pub cfi: Option<String>,
    pub percent: Option<f64>,
    pub page: Option<i64>,
    pub position_hex: Option<String>,
}

/// Parse a `progress_json` blob into its typed position. `None` and
/// unparsable/non-object blobs parse to an empty position (all `None`),
/// matching [`progress_file_refs`]' fail-closed rule.
pub fn parse_progress(progress_json: Option<&str>) -> ProgressData {
    let Some(raw) = progress_json else {
        return ProgressData::default();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return ProgressData::default();
    };
    ProgressData {
        file_id: value.get("file_id").and_then(|v| v.as_i64()),
        file_uuid: value
            .get("file_uuid")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        cfi: value
            .get("cfi")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        percent: value.get("percent").and_then(|v| v.as_f64()),
        page: value.get("page").and_then(|v| v.as_i64()),
        position_hex: value
            .get("position_hex")
            .and_then(|v| v.as_str())
            .map(str::to_string),
    }
}

/// Serialize a typed position into its canonical `progress_json`
/// envelope. An all-absent position serializes to `None` (stored as
/// SQL `NULL`, never an empty `{"v":1}`); otherwise every present key
/// is emitted exactly once. Callers validate the inputs first (caps
/// live server-side), so the output stays well under the blob cap.
pub fn progress_to_json(data: &ProgressData) -> Option<String> {
    if data.file_id.is_none()
        && data.file_uuid.is_none()
        && data.cfi.is_none()
        && data.percent.is_none()
        && data.page.is_none()
        && data.position_hex.is_none()
    {
        return None;
    }
    let mut obj = serde_json::Map::new();
    obj.insert("v".to_string(), serde_json::json!(1));
    if let Some(file_id) = data.file_id {
        obj.insert("file_id".to_string(), serde_json::json!(file_id));
    }
    if let Some(file_uuid) = &data.file_uuid {
        obj.insert(
            "file_uuid".to_string(),
            serde_json::Value::String(file_uuid.clone()),
        );
    }
    if let Some(cfi) = &data.cfi {
        obj.insert("cfi".to_string(), serde_json::Value::String(cfi.clone()));
    }
    if let Some(percent) = data.percent {
        obj.insert("percent".to_string(), serde_json::json!(percent));
    }
    if let Some(page) = data.page {
        obj.insert("page".to_string(), serde_json::json!(page));
    }
    if let Some(position_hex) = &data.position_hex {
        obj.insert(
            "position_hex".to_string(),
            serde_json::Value::String(position_hex.clone()),
        );
    }
    Some(serde_json::Value::Object(obj).to_string())
}

/// Reference-transfer marker accumulator (migration 0006): append one
/// `{collection_id, rel_path_raw, rel_path_norm, content_hash}` entry to
/// the prior `transferred_from` list (de-duplicated on the whole
/// entry: an identical transfer already recorded is not appended
/// twice; the same path with changed bytes IS a new fact and appends).
/// Prior entries are preserved verbatim (double transfers accumulate).
/// A corrupt or missing prior value starts a fresh history —
/// provenance must never block a move that already passed authorization.
pub fn transferred_from_with(
    existing: Option<&str>,
    collection_id: i64,
    rel_path_raw: &str,
    rel_path_norm: &str,
    content_hash: &str,
) -> String {
    let mut obj = match existing.and_then(|e| serde_json::from_str::<serde_json::Value>(e).ok()) {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    let mut entries: Vec<serde_json::Value> = obj
        .get("transferred_from")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let entry = serde_json::json!({
        "collection_id": collection_id,
        "rel_path_raw": rel_path_raw,
        "rel_path_norm": rel_path_norm,
        "content_hash": content_hash,
    });
    if !entries.contains(&entry) {
        entries.push(entry);
    }
    obj.insert("v".to_string(), serde_json::json!(1));
    obj.insert(
        "transferred_from".to_string(),
        serde_json::Value::Array(entries),
    );
    serde_json::Value::Object(obj).to_string()
}

/// Flatten every [`TransferredMark`] in the marker column: one entry
/// per recorded transfer, with all fields read. Corrupt or partial
/// entries are skipped (fail open by leaving the bytes scanned
/// normally — a marker must never break a scan).
pub fn parse_transferred_marks(existing: Option<&str>) -> Vec<crate::TransferredMark> {
    let Some(raw) = existing else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(entries) = value.get("transferred_from").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|e| {
            let source_collection_id = e.get("collection_id")?.as_i64()?;
            let rel_path_raw = e.get("rel_path_raw")?.as_str()?.to_string();
            let rel_path_norm = e
                .get("rel_path_norm")
                .and_then(|v| v.as_str())
                .unwrap_or(&rel_path_raw)
                .to_string();
            let content_hash = e.get("content_hash")?.as_str()?.to_string();
            Some(crate::TransferredMark {
                source_collection_id,
                rel_path_raw,
                rel_path_norm,
                content_hash,
            })
        })
        .collect()
}

// ---- row types ----
