use std::collections::HashSet;

/// Parse `metadata_locked_json`. Missing/NULL/empty is unlocked. Accepted
/// shapes: a JSON array of strings, or an object with a `fields` / `locked` /
/// `locked_fields` array of strings (plus an optional numeric `v`). Anything
/// else is an unknown shape and the caller skips that book with a warning.
pub(crate) fn parse_locked(raw: &str) -> Result<HashSet<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "{}" || trimmed == "[]" {
        return Ok(HashSet::new());
    }
    let v: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid JSON: {e}"))?;
    match v {
        serde_json::Value::Null => Ok(HashSet::new()),
        serde_json::Value::Array(items) => parse_locked_array(items),
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                return Ok(HashSet::new());
            }
            if map.len() == 1 && map.contains_key("v") {
                return Ok(HashSet::new());
            }
            let mut key: Option<&str> = None;
            for candidate in ["fields", "locked", "locked_fields", "lockedFields"] {
                if map.contains_key(candidate) {
                    key = Some(candidate);
                    break;
                }
            }
            let Some(k) = key else {
                return Err("unknown object shape (expected fields/locked array)".to_string());
            };
            let value_arr = map.get(k).cloned();
            match value_arr {
                Some(serde_json::Value::Array(items)) => parse_locked_array(items),
                _ => Err("locked list must be an array of strings".to_string()),
            }
        }
        _ => Err("unknown shape (expected array or object with fields array)".to_string()),
    }
}

pub(crate) fn parse_locked_array(items: Vec<serde_json::Value>) -> Result<HashSet<String>, String> {
    let mut out = HashSet::new();
    for item in items {
        match item {
            serde_json::Value::String(s) => {
                let t = s.trim().to_lowercase();
                if !t.is_empty() {
                    out.insert(t);
                }
            }
            _ => return Err("locked list must be an array of strings".to_string()),
        }
    }
    Ok(out)
}

pub(crate) fn is_locked(locked: &HashSet<String>, aliases: &[&str]) -> bool {
    aliases.iter().any(|a| locked.contains(&a.to_lowercase()))
}

/// Public view of the locked-field set parsed from a book's
/// `metadata_locked_json` (same parser the importer uses). Field names are
/// lower-cased. An empty/`null`/`{}` value means nothing is locked.
pub fn locked_field_names(raw: &str) -> Result<HashSet<String>, String> {
    parse_locked(raw)
}

/// Whether any of `aliases` (the Calibre importer’s names for one field)
/// is locked. Callers pass the importer’s alias list for the field they
/// are about to write, so HTTP edits cannot widen what the importer
/// treats as locked.
pub fn is_locked_field(locked: &HashSet<String>, aliases: &[&str]) -> bool {
    is_locked(locked, aliases)
}
