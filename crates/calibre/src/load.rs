use super::norms::{table_columns, table_exists};
use lgl_formats::{ParseLimits, clean_text_field};
use sqlx::{Row, SqlitePool};
use std::collections::HashMap;

pub(crate) fn map_datatype(raw: &str) -> Option<&'static str> {
    match raw.trim().to_lowercase().as_str() {
        "text" => Some("text"),
        "int" | "integer" => Some("int"),
        "float" | "real" => Some("float"),
        "bool" | "boolean" => Some("bool"),
        "datetime" | "date" => Some("datetime"),
        "series" => Some("series"),
        "enumeration" | "enum" => Some("enumeration"),
        _ => None,
    }
}

pub(crate) fn first_language(raw: &str) -> Option<String> {
    raw.split(',')
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(|s| s.to_string())
}

pub(crate) fn value_to_json(mapped_type: &str, raw: &str) -> anyhow::Result<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match mapped_type {
        "int" => {
            if let Ok(v) = trimmed.parse::<i64>() {
                Ok(Some(serde_json::to_string(&v)?))
            } else if let Ok(f) = trimmed.parse::<f64>()
                && f.is_finite()
            {
                Ok(Some(serde_json::to_string(&(f as i64))?))
            } else {
                anyhow::bail!("invalid int value {raw:?}")
            }
        }
        "float" => {
            let f: f64 = trimmed
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid float value {raw:?}"))?;
            if !f.is_finite() {
                anyhow::bail!("non-finite float value {raw:?}");
            }
            Ok(Some(serde_json::to_string(&f)?))
        }
        "bool" => {
            let lower = trimmed.to_lowercase();
            let b = match lower.as_str() {
                "1" | "true" | "t" | "yes" | "y" => true,
                "0" | "false" | "f" | "no" | "n" => false,
                _ => {
                    if let Ok(v) = trimmed.parse::<i64>() {
                        v != 0
                    } else {
                        anyhow::bail!("invalid bool value {raw:?}");
                    }
                }
            };
            Ok(Some(serde_json::to_string(&b)?))
        }
        _ => Ok(Some(serde_json::to_string(raw)?)),
    }
}

pub(crate) async fn load_linked_names(
    pool: &SqlitePool,
    vocab_table: &str,
    link_table: &str,
    link_value_col: &str,
    warnings: &mut Vec<String>,
) -> anyhow::Result<HashMap<i64, Vec<String>>> {
    if !table_exists(pool, vocab_table).await? {
        warnings.push(format!(
            "calibre database missing table '{vocab_table}'; skipping {vocab_table}"
        ));
        return Ok(HashMap::new());
    }
    if !table_exists(pool, link_table).await? {
        warnings.push(format!(
            "calibre database missing table '{link_table}'; skipping {vocab_table}"
        ));
        return Ok(HashMap::new());
    }
    let vocab_cols = table_columns(pool, vocab_table).await?;
    if !vocab_cols.contains("id") || !vocab_cols.contains("name") {
        warnings.push(format!(
            "table '{vocab_table}' lacks id/name columns; skipping {vocab_table}"
        ));
        return Ok(HashMap::new());
    }
    let link_cols = table_columns(pool, link_table).await?;
    if !link_cols.contains("book") || !link_cols.contains(link_value_col) {
        warnings.push(format!(
            "table '{link_table}' lacks book/{link_value_col} columns; skipping {vocab_table}"
        ));
        return Ok(HashMap::new());
    }
    // Table/column identifiers above are static literals, safe to interpolate.
    let vocab_sql = format!("SELECT id, name FROM {vocab_table}");
    let vocab_rows = sqlx::query(sqlx::AssertSqlSafe(vocab_sql))
        .fetch_all(pool)
        .await
        .map_err(|e| anyhow::anyhow!("reading calibre {vocab_table}: {e}"))?;
    let limits = ParseLimits::default();
    let mut id_to_name: HashMap<i64, String> = HashMap::new();
    for r in &vocab_rows {
        let id: Option<i64> = r.try_get("id").ok();
        let name: Option<String> = r.try_get("name").ok();
        // Single EPUB boundary (S1): authors/tags/series/publishers
        // go through `clean_text_field` (strip + truncate).
        if let (Some(id), Some(name)) = (id, name)
            && let Some(cleaned) = clean_text_field(&name, limits.max_field_len)
        {
            id_to_name.insert(id, cleaned);
        }
    }
    let link_sql = format!("SELECT book, {link_value_col} FROM {link_table}");
    let link_rows = sqlx::query(sqlx::AssertSqlSafe(link_sql))
        .fetch_all(pool)
        .await
        .map_err(|e| anyhow::anyhow!("reading calibre {link_table}: {e}"))?;
    let mut out: HashMap<i64, Vec<String>> = HashMap::new();
    for r in &link_rows {
        let book: Option<i64> = r.try_get("book").ok();
        let vid: Option<i64> = r.try_get(link_value_col).ok();
        let (Some(book), Some(vid)) = (book, vid) else {
            continue;
        };
        if let Some(name) = id_to_name.get(&vid) {
            out.entry(book).or_default().push(name.clone());
        }
    }
    Ok(out)
}
