use sqlx::{Row, SqlitePool};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone)]
pub(crate) struct CalibreBook {
    pub(crate) id: i64,
    pub(crate) title: Option<String>,
    pub(crate) sort: Option<String>,
    pub(crate) pubdate: Option<String>,
    pub(crate) series_index: Option<f64>,
    pub(crate) languages: Option<String>,
    pub(crate) rating_raw: Option<f64>,
    pub(crate) path: Option<String>,
    pub(crate) locked_json: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct CustomColumn {
    pub(crate) num: i64,
    pub(crate) key: String,
    pub(crate) label_display: String,
    pub(crate) datatype_raw: String,
    pub(crate) mapped_type: String,
    pub(crate) multi: bool,
    pub(crate) field_id: Option<i64>,
    pub(crate) values: HashMap<i64, Vec<String>>,
}

#[derive(Debug, Default)]
pub(crate) struct CalibreData {
    pub(crate) books: Vec<CalibreBook>,
    pub(crate) authors: HashMap<i64, Vec<String>>,
    pub(crate) tags: HashMap<i64, Vec<String>>,
    pub(crate) series: HashMap<i64, Vec<String>>,
    pub(crate) publishers: HashMap<i64, Vec<String>>,
    pub(crate) identifiers: HashMap<i64, Vec<(String, String)>>,
    pub(crate) comments: HashMap<i64, String>,
    pub(crate) customs: Vec<CustomColumn>,
    pub(crate) stems: HashMap<i64, Vec<String>>,
}

pub(crate) fn is_valid_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(crate) async fn table_exists(pool: &SqlitePool, table: &str) -> anyhow::Result<bool> {
    let n: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(table)
            .fetch_one(pool)
            .await
            .map_err(|e| anyhow::anyhow!("reading calibre sqlite_master: {e}"))?;
    Ok(n > 0)
}

pub(crate) async fn table_columns(
    pool: &SqlitePool,
    table: &str,
) -> anyhow::Result<HashSet<String>> {
    if !is_valid_ident(table) {
        anyhow::bail!("invalid table name for introspection: {table:?}");
    }
    let sql = format!("PRAGMA table_info({table})");
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
        .map_err(|e| anyhow::anyhow!("introspecting calibre table {table}: {e}"))?;
    let mut out = HashSet::new();
    for r in &rows {
        if let Ok(name) = r.try_get::<String, _>("name") {
            out.insert(name);
        }
    }
    Ok(out)
}

pub(crate) fn nfc(s: &str) -> String {
    s.nfc().collect()
}

pub(crate) fn normalize_dir(p: &str) -> String {
    nfc(p.replace('\\', "/").trim().trim_matches('/').trim())
}

pub(crate) fn parent_dir(norm_path: &str) -> String {
    match norm_path.rfind('/') {
        Some(i) => norm_path[..i].to_string(),
        None => String::new(),
    }
}

pub(crate) fn file_stem_lower(norm_path: &str) -> String {
    let file = match norm_path.rfind('/') {
        Some(i) => &norm_path[i + 1..],
        None => norm_path,
    };
    let stem = match file.rfind('.') {
        Some(i) => &file[..i],
        None => file,
    };
    nfc(stem).to_lowercase()
}
