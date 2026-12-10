//! Read-only Calibre importer.
//!
//! Reads an existing Calibre library's `metadata.db` strictly read-only and
//! fills empty fields of already-scanned books. Never writes into the Calibre
//! library: the Calibre handle is opened with `read_only(true)` (SQLite
//! equivalent of URI `mode=ro`) and only `SELECT` / `PRAGMA` statements are
//! issued against it.
//!
//! Mapping is fill-empty-only and locked-field aware. Schema surprises in the
//! Calibre database (missing optional tables/columns, unknown custom
//! datatypes, out-of-range values) are reported in [`CalibreReport::warnings`]
//! rather than changing our schema.

use libris_storage::Db;
use sqlx::{Row, SqlitePool};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Default)]
pub struct CalibreImportOptions {
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CalibreReport {
    pub books_seen: usize,
    pub books_matched: usize,
    pub fields_filled: usize,
    pub books_skipped: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
struct CalibreBook {
    id: i64,
    title: Option<String>,
    sort: Option<String>,
    pubdate: Option<String>,
    series_index: Option<f64>,
    languages: Option<String>,
    rating_raw: Option<f64>,
    path: Option<String>,
    locked_json: Option<String>,
}

#[derive(Debug, Clone)]
struct CustomColumn {
    num: i64,
    key: String,
    label_display: String,
    datatype_raw: String,
    mapped_type: String,
    multi: bool,
    field_id: Option<i64>,
    values: HashMap<i64, Vec<String>>,
}

#[derive(Debug, Default)]
struct CalibreData {
    books: Vec<CalibreBook>,
    authors: HashMap<i64, Vec<String>>,
    tags: HashMap<i64, Vec<String>>,
    series: HashMap<i64, Vec<String>>,
    publishers: HashMap<i64, Vec<String>>,
    identifiers: HashMap<i64, Vec<(String, String)>>,
    comments: HashMap<i64, String>,
    customs: Vec<CustomColumn>,
    stems: HashMap<i64, Vec<String>>,
}

fn is_valid_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

async fn table_exists(pool: &SqlitePool, table: &str) -> anyhow::Result<bool> {
    let n: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(table)
            .fetch_one(pool)
            .await
            .map_err(|e| anyhow::anyhow!("reading calibre sqlite_master: {e}"))?;
    Ok(n > 0)
}

async fn table_columns(pool: &SqlitePool, table: &str) -> anyhow::Result<HashSet<String>> {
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

fn nfc(s: &str) -> String {
    s.nfc().collect()
}

fn normalize_dir(p: &str) -> String {
    nfc(p.replace('\\', "/").trim().trim_matches('/').trim())
}

fn parent_dir(norm_path: &str) -> String {
    match norm_path.rfind('/') {
        Some(i) => norm_path[..i].to_string(),
        None => String::new(),
    }
}

fn file_stem_lower(norm_path: &str) -> String {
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

/// Parse `metadata_locked_json`. Missing/NULL/empty is unlocked. Accepted
/// shapes: a JSON array of strings, or an object with a `fields` / `locked` /
/// `locked_fields` array of strings (plus an optional numeric `v`). Anything
/// else is an unknown shape and the caller skips that book with a warning.
fn parse_locked(raw: &str) -> Result<HashSet<String>, String> {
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

fn parse_locked_array(items: Vec<serde_json::Value>) -> Result<HashSet<String>, String> {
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

fn is_locked(locked: &HashSet<String>, aliases: &[&str]) -> bool {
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

fn map_datatype(raw: &str) -> Option<&'static str> {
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

fn first_language(raw: &str) -> Option<String> {
    raw.split(',')
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(|s| s.to_string())
}

fn value_to_json(mapped_type: &str, raw: &str) -> anyhow::Result<Option<String>> {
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

async fn load_linked_names(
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
    let mut id_to_name: HashMap<i64, String> = HashMap::new();
    for r in &vocab_rows {
        let id: Option<i64> = r.try_get("id").ok();
        let name: Option<String> = r.try_get("name").ok();
        if let (Some(id), Some(name)) = (id, name)
            && !name.trim().is_empty()
        {
            id_to_name.insert(id, name.trim().to_string());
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

async fn load_calibre_data(
    pool: &SqlitePool,
    warnings: &mut Vec<String>,
) -> anyhow::Result<CalibreData> {
    let mut data = CalibreData::default();
    let books_cols = table_columns(pool, "books").await?;

    // Load books with whatever columns exist.
    let mut cols: Vec<String> = vec!["id".to_string()];
    for c in [
        "title",
        "sort",
        "pubdate",
        "series_index",
        "languages",
        "language",
        "rating",
        "path",
        "metadata_locked_json",
    ] {
        if books_cols.contains(c) {
            if c == "rating" || c == "series_index" {
                cols.push(format!("CAST({c} AS REAL) AS {c}"));
            } else {
                cols.push(c.to_string());
            }
        }
    }
    for c in ["title", "sort", "pubdate", "series_index", "rating", "path"] {
        if !books_cols.contains(c) {
            warnings.push(format!(
                "books table has no '{c}' column; that field will be skipped"
            ));
        }
    }
    if !books_cols.contains("languages") && !books_cols.contains("language") {
        warnings.push(
            "books table has no languages/language column; language will be skipped".to_string(),
        );
    }
    if !books_cols.contains("metadata_locked_json") {
        warnings.push(
            "books table has no metadata_locked_json column; Calibre locks ignored".to_string(),
        );
    }
    let books_sql = format!("SELECT {} FROM books ORDER BY id", cols.join(", "));
    let book_rows = sqlx::query(sqlx::AssertSqlSafe(books_sql))
        .fetch_all(pool)
        .await
        .map_err(|e| anyhow::anyhow!("reading calibre books: {e}"))?;
    for r in &book_rows {
        let id: i64 = r
            .try_get("id")
            .map_err(|e| anyhow::anyhow!("calibre book missing id: {e}"))?;
        let get_str = |name: &str| -> Option<String> {
            if books_cols.contains(name) {
                r.try_get::<Option<String>, _>(name).ok().flatten()
            } else {
                None
            }
        };
        let get_num = |name: &str| -> Option<f64> {
            if books_cols.contains(name) {
                r.try_get::<Option<f64>, _>(name).ok().flatten()
            } else {
                None
            }
        };
        let languages = get_str("languages").or_else(|| get_str("language"));
        data.books.push(CalibreBook {
            id,
            title: get_str("title"),
            sort: get_str("sort"),
            pubdate: get_str("pubdate"),
            series_index: get_num("series_index"),
            languages,
            rating_raw: get_num("rating"),
            path: get_str("path"),
            locked_json: get_str("metadata_locked_json"),
        });
    }

    data.authors =
        load_linked_names(pool, "authors", "books_authors_link", "author", warnings).await?;
    data.tags = load_linked_names(pool, "tags", "books_tags_link", "tag", warnings).await?;
    data.series =
        load_linked_names(pool, "series", "books_series_link", "series", warnings).await?;
    data.publishers = load_linked_names(
        pool,
        "publishers",
        "books_publishers_link",
        "publisher",
        warnings,
    )
    .await?;

    // Identifiers: (book, type, val).
    if !table_exists(pool, "identifiers").await? {
        warnings
            .push("calibre database missing table 'identifiers'; skipping identifiers".to_string());
    } else {
        let cols = table_columns(pool, "identifiers").await?;
        if !cols.contains("book") || !cols.contains("type") || !cols.contains("val") {
            warnings.push(
                "identifiers table lacks book/type/val columns; skipping identifiers".to_string(),
            );
        } else {
            let rows = sqlx::query("SELECT book, type, val FROM identifiers")
                .fetch_all(pool)
                .await
                .map_err(|e| anyhow::anyhow!("reading calibre identifiers: {e}"))?;
            for r in &rows {
                let book: Option<i64> = r.try_get("book").ok();
                let scheme: Option<String> = r.try_get("type").ok();
                let value: Option<String> = r.try_get("val").ok();
                if let (Some(book), Some(scheme), Some(value)) = (book, scheme, value)
                    && !scheme.trim().is_empty()
                    && !value.trim().is_empty()
                {
                    data.identifiers
                        .entry(book)
                        .or_default()
                        .push((scheme.trim().to_string(), value.trim().to_string()));
                }
            }
        }
    }

    // Comments: first non-empty text per book.
    if !table_exists(pool, "comments").await? {
        warnings
            .push("calibre database missing table 'comments'; skipping descriptions".to_string());
    } else {
        let cols = table_columns(pool, "comments").await?;
        if !cols.contains("book") || !cols.contains("text") {
            warnings
                .push("comments table lacks book/text columns; skipping descriptions".to_string());
        } else {
            let rows = sqlx::query("SELECT book, text FROM comments")
                .fetch_all(pool)
                .await
                .map_err(|e| anyhow::anyhow!("reading calibre comments: {e}"))?;
            for r in &rows {
                let book: Option<i64> = r.try_get("book").ok();
                let text: Option<String> = r.try_get("text").ok();
                if let (Some(book), Some(text)) = (book, text)
                    && !text.trim().is_empty()
                    && !data.comments.contains_key(&book)
                {
                    data.comments.insert(book, text);
                }
            }
        }
    }

    // Optional data table for file-stem matching (present in real libraries,
    // absent in the minimal fixture): file stems per book.
    if table_exists(pool, "data").await? {
        let cols = table_columns(pool, "data").await?;
        if cols.contains("book") && cols.contains("name") {
            let rows = sqlx::query("SELECT book, name FROM data")
                .fetch_all(pool)
                .await
                .map_err(|e| anyhow::anyhow!("reading calibre data: {e}"))?;
            for r in &rows {
                let book: Option<i64> = r.try_get("book").ok();
                let name: Option<String> = r.try_get("name").ok();
                if let (Some(book), Some(name)) = (book, name)
                    && !name.trim().is_empty()
                {
                    data.stems
                        .entry(book)
                        .or_default()
                        .push(nfc(name.trim()).to_lowercase());
                }
            }
        }
    }

    // Custom columns.
    if !table_exists(pool, "custom_columns").await? {
        warnings.push(
            "calibre database missing table 'custom_columns'; skipping custom columns".to_string(),
        );
    } else {
        let cc_cols = table_columns(pool, "custom_columns").await?;
        if !cc_cols.contains("num") || !cc_cols.contains("datatype") {
            warnings.push(
                "custom_columns table lacks num/datatype columns; skipping custom columns"
                    .to_string(),
            );
        } else {
            let rows = sqlx::query("SELECT * FROM custom_columns")
                .fetch_all(pool)
                .await
                .map_err(|e| anyhow::anyhow!("reading calibre custom_columns: {e}"))?;
            for r in &rows {
                let num: Option<i64> = r.try_get("num").ok();
                let datatype: Option<String> = r.try_get("datatype").ok();
                let (Some(num), Some(datatype)) = (num, datatype) else {
                    warnings.push("custom column without num/datatype; skipping".to_string());
                    continue;
                };
                let Some(mapped) = map_datatype(&datatype) else {
                    warnings.push(format!(
                        "custom column {num} has unknown datatype '{datatype}'; skipping column"
                    ));
                    continue;
                };
                let label: Option<String> = r.try_get::<Option<String>, _>("label").ok().flatten();
                let name: Option<String> = r.try_get::<Option<String>, _>("name").ok().flatten();
                let slug = label
                    .as_ref()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| name.as_ref().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("custom_{num}"));
                let label_display = name
                    .as_ref()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| slug.clone());
                let multi: bool = r
                    .try_get::<Option<i64>, _>("is_multiple")
                    .ok()
                    .flatten()
                    .is_some_and(|v| v != 0);
                let table_name = format!("custom_column_{num}");
                if !is_valid_ident(&table_name) {
                    warnings.push(format!(
                        "custom column {num} has invalid table name; skipping column"
                    ));
                    continue;
                }
                if !table_exists(pool, &table_name).await? {
                    warnings.push(format!(
                        "custom column table '{table_name}' missing; skipping column"
                    ));
                    continue;
                }
                let cols = table_columns(pool, &table_name).await?;
                if !cols.contains("book") || !cols.contains("val") {
                    warnings.push(format!(
                        "custom column table '{table_name}' lacks book/val columns; skipping column"
                    ));
                    continue;
                }
                let sql = format!("SELECT book, CAST(val AS TEXT) AS val FROM {table_name}");
                let vrows = sqlx::query(sqlx::AssertSqlSafe(sql))
                    .fetch_all(pool)
                    .await
                    .map_err(|e| anyhow::anyhow!("reading calibre {table_name}: {e}"))?;
                let mut values: HashMap<i64, Vec<String>> = HashMap::new();
                for vr in &vrows {
                    let book: Option<i64> = vr.try_get("book").ok();
                    let val: Option<String> = vr.try_get("val").ok();
                    if let (Some(book), Some(val)) = (book, val)
                        && !val.trim().is_empty()
                    {
                        values.entry(book).or_default().push(val);
                    }
                }
                data.customs.push(CustomColumn {
                    num,
                    key: format!("calibre:{slug}"),
                    label_display,
                    datatype_raw: datatype.trim().to_string(),
                    mapped_type: mapped.to_string(),
                    multi,
                    field_id: None,
                    values,
                });
            }
        }
    }
    Ok(data)
}

/// Import Calibre metadata into an already-scanned collection.
///
/// `opts.dry_run` runs the whole import inside a [`libris_storage::Tx`] and
/// rolls it back instead of committing, so the report reflects what would be
/// written without writing anything.
pub async fn import_collection(
    db: &Db,
    collection_id: i64,
    calibre_db_path: &Path,
    opts: &CalibreImportOptions,
) -> anyhow::Result<CalibreReport> {
    db.get_collection(collection_id)
        .await
        .map_err(|e| anyhow::anyhow!("collection id {collection_id} not found: {e}"))?;
    if !calibre_db_path.exists() {
        anyhow::bail!("calibre database not found: {}", calibre_db_path.display());
    }
    if calibre_db_path.is_dir() {
        anyhow::bail!(
            "calibre database path is a directory: {}",
            calibre_db_path.display()
        );
    }
    // Read-only invariant: opened with read_only(true) (the sqlx equivalent of
    // a SQLite URI `mode=ro`) plus create_if_missing(false); only SELECT and
    // PRAGMA statements below ever touch this handle.
    let connect_opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(calibre_db_path)
        .read_only(true)
        .create_if_missing(false);
    let pool = sqlx::SqlitePool::connect_with(connect_opts)
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "failed to open calibre database read-only {}: {e}",
                calibre_db_path.display()
            )
        })?;
    let mut warnings: Vec<String> = Vec::new();
    let data = match (async {
        if !table_exists(&pool, "books").await? {
            anyhow::bail!("calibre database has no 'books' table");
        }
        load_calibre_data(&pool, &mut warnings).await
    })
    .await
    {
        Ok(d) => d,
        Err(e) => {
            pool.close().await;
            return Err(e);
        }
    };
    pool.close().await;

    let mut tx = db.transaction().await?;
    let files: Vec<libris_storage::BookFileRow> =
        tx.list_files_by_collection(collection_id).await?;
    let mut by_dir: HashMap<String, Vec<libris_storage::BookFileRow>> = HashMap::new();
    for f in files {
        if f.status != "present" {
            continue;
        }
        by_dir
            .entry(parent_dir(&f.rel_path_norm))
            .or_default()
            .push(f);
    }

    // Ensure custom field definitions once per column (inside the tx so a
    // dry run rolls them back too).
    let mut customs = data.customs;
    for col in &mut customs {
        let config = serde_json::json!({
            "v": 1,
            "calibre_datatype": col.datatype_raw,
            "calibre_num": col.num,
        })
        .to_string();
        let field_id = tx
            .ensure_field_definition(
                &col.key,
                &col.label_display,
                &col.mapped_type,
                col.multi,
                "calibre",
                &config,
            )
            .await?;
        col.field_id = Some(field_id);
    }

    let mut report = CalibreReport {
        books_seen: data.books.len(),
        books_matched: 0,
        fields_filled: 0,
        books_skipped: 0,
        warnings,
    };

    for b in &data.books {
        let Some(raw_path) = b.path.as_deref().filter(|p| !p.trim().is_empty()) else {
            report
                .warnings
                .push(format!("calibre book {} has no path; skipped", b.id));
            continue;
        };
        let calibre_dir = normalize_dir(raw_path);
        let Some(candidates) = by_dir.get(&calibre_dir) else {
            report.warnings.push(format!(
                "calibre book {} path '{raw_path}' has no matching directory in collection {collection_id}; skipped",
                b.id
            ));
            continue;
        };
        let mut matched_files: Vec<&libris_storage::BookFileRow> = candidates.iter().collect();
        if let Some(expected) = data.stems.get(&b.id)
            && !expected.is_empty()
        {
            let expected_set: HashSet<&String> = expected.iter().collect();
            matched_files.retain(|f| expected_set.contains(&file_stem_lower(&f.rel_path_norm)));
            if matched_files.is_empty() {
                report.warnings.push(format!(
                    "calibre book {} path '{raw_path}' has no files matching its data-table stems; skipped",
                    b.id
                ));
                continue;
            }
        }
        let mut book_ids: Vec<i64> = matched_files.iter().map(|f| f.book_id).collect();
        book_ids.sort_unstable();
        book_ids.dedup();
        let book_id = match book_ids.as_slice() {
            [single] => *single,
            [] => {
                report.warnings.push(format!(
                    "calibre book {} path '{raw_path}' matched no files; skipped",
                    b.id
                ));
                continue;
            }
            many => {
                report.warnings.push(format!(
                    "calibre book {} path '{raw_path}' is ambiguous (maps to books {many:?}); skipped without merging",
                    b.id
                ));
                continue;
            }
        };
        let book_row = tx.get_book(book_id).await?;
        let mut locked = match parse_locked(&book_row.metadata_locked_json) {
            Ok(s) => s,
            Err(e) => {
                report.warnings.push(format!(
                    "book {book_id} (calibre {}) has unknown metadata_locked_json shape ({e}); skipped",
                    b.id
                ));
                continue;
            }
        };
        if let Some(cal_lock_raw) = &b.locked_json {
            match parse_locked(cal_lock_raw) {
                Ok(s) => locked.extend(s),
                Err(e) => {
                    report.warnings.push(format!(
                        "calibre book {} has unknown metadata_locked_json shape ({e}); ignoring Calibre lock",
                        b.id
                    ));
                }
            }
        }
        report.books_matched += 1;

        if !is_locked(&locked, &["title"])
            && book_row.title.trim().is_empty()
            && let Some(title) = b.title.as_deref().filter(|t| !t.trim().is_empty())
            && tx.fill_title_if_empty(book_id, title).await?
        {
            report.fields_filled += 1;
        }
        if !is_locked(&locked, &["title_sort", "sort"]) && book_row.title_sort.trim().is_empty() {
            let sort_val = b
                .sort
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| b.title.as_deref().filter(|t| !t.trim().is_empty()));
            if let Some(sv) = sort_val
                && tx.fill_title_sort_if_empty(book_id, sv).await?
            {
                report.fields_filled += 1;
            }
        }
        if !is_locked(&locked, &["series", "series_id"])
            && book_row.series_id.is_none()
            && let Some(names) = data.series.get(&b.id)
            && let Some(name) = names.first()
            && tx.fill_series_if_empty(book_id, name).await?
        {
            report.fields_filled += 1;
        }
        if !is_locked(&locked, &["series_index", "series"])
            && book_row.series_index.is_none()
            && let Some(idx) = b.series_index
            && idx.is_finite()
            && tx.fill_series_index_if_empty(book_id, idx).await?
        {
            report.fields_filled += 1;
        }
        if !is_locked(&locked, &["publisher", "publisher_id"])
            && book_row.publisher_id.is_none()
            && let Some(names) = data.publishers.get(&b.id)
            && let Some(name) = names.first()
            && tx.fill_publisher_if_empty(book_id, name).await?
        {
            report.fields_filled += 1;
        }
        if !is_locked(&locked, &["language", "lang", "languages"])
            && book_row
                .language
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && let Some(raw) = b.languages.as_deref()
            && let Some(lang) = first_language(raw)
            && tx.fill_language_if_empty(book_id, &lang).await?
        {
            report.fields_filled += 1;
        }
        if !is_locked(&locked, &["pubdate", "pub_date", "date"])
            && book_row
                .pubdate
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && let Some(pd) = b.pubdate.as_deref().filter(|s| !s.trim().is_empty())
            && tx.fill_pubdate_if_empty(book_id, pd).await?
        {
            report.fields_filled += 1;
        }
        if !is_locked(&locked, &["description", "comments", "comment"])
            && book_row
                .description
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && let Some(desc) = data.comments.get(&b.id)
            && tx.fill_description_if_empty(book_id, desc).await?
        {
            report.fields_filled += 1;
        }
        if book_row.source_rating.is_none()
            && !is_locked(&locked, &["rating", "source_rating"])
            && let Some(r) = b.rating_raw
        {
            if r <= 0.0 {
                // 0 means unrated in Calibre: nothing to map.
            } else if r > 10.0 || !r.is_finite() {
                report.warnings.push(format!(
                    "calibre book {} has out-of-range rating {r}; rating skipped",
                    b.id
                ));
            } else {
                let mapped = (r / 2.0).round() as i64;
                if tx.fill_source_rating_if_null(book_id, mapped).await? {
                    report.fields_filled += 1;
                }
            }
        }

        if !is_locked(&locked, &["identifiers", "identifier"])
            && let Some(ids) = data.identifiers.get(&b.id)
        {
            for (scheme, value) in ids {
                if is_locked(&locked, &["isbn"]) && scheme.trim().eq_ignore_ascii_case("isbn") {
                    continue;
                }
                if !tx.identifier_exists(book_id, scheme, value).await? {
                    tx.insert_identifier(book_id, scheme, value).await?;
                    report.fields_filled += 1;
                }
            }
        }

        if !is_locked(&locked, &["authors", "author", "author_sort"])
            && tx.count_book_authors(book_id).await? == 0
            && let Some(names) = data.authors.get(&b.id)
        {
            for (pos, name) in names.iter().enumerate() {
                let aid = tx.ensure_author(name).await?;
                tx.link_author(book_id, aid, pos as i64).await?;
                report.fields_filled += 1;
            }
        }
        if !is_locked(&locked, &["tags", "tag"])
            && tx.count_book_tags(book_id).await? == 0
            && let Some(names) = data.tags.get(&b.id)
        {
            for name in names {
                let tid = tx.ensure_tag(name).await?;
                tx.link_tag(book_id, tid).await?;
                report.fields_filled += 1;
            }
        }

        for col in &customs {
            let Some(field_id) = col.field_id else {
                continue;
            };
            let key_lower = col.key.to_lowercase();
            let slug_lower = col
                .key
                .strip_prefix("calibre:")
                .unwrap_or(&col.key)
                .to_lowercase();
            if locked.contains(&key_lower) || locked.contains(&slug_lower) {
                continue;
            }
            if tx.has_field_value(book_id, field_id).await? {
                continue;
            }
            let Some(raws) = col.values.get(&b.id) else {
                continue;
            };
            for raw in raws {
                match value_to_json(&col.mapped_type, raw) {
                    Ok(Some(json)) => {
                        if tx.insert_field_value(book_id, field_id, &json).await? {
                            report.fields_filled += 1;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        report.warnings.push(format!(
                            "book {book_id} custom column {}: {e}; value skipped",
                            col.key
                        ));
                    }
                }
            }
        }
    }

    report.books_skipped = report.books_seen.saturating_sub(report.books_matched);
    if opts.dry_run {
        drop(tx);
    } else {
        tx.outbox_emit(
            "calibre.imported",
            &format!(
                "{{\"collection_id\":{collection_id},\"matched\":{}}}",
                report.books_matched
            ),
        )
        .await?;
        tx.commit().await?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use libris_core::CollectionMode;
    use libris_formats::ParseLimits;
    use libris_scanner::{ScanOptions, scan_collection};
    use std::path::PathBuf;

    fn test_opts(cache: &Path) -> ScanOptions {
        ScanOptions {
            deep: false,
            ignore_patterns: Vec::new(),
            cache_dir: cache.to_path_buf(),
            parse_limits: ParseLimits::default(),
        }
    }

    fn minimal_epub(marker: &str) -> Vec<u8> {
        let container = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
        let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"></metadata>
  <manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="t"/></spine>
</package>"#;
        let xhtml = format!("<html><body>{marker}</body></html>");
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in [
            ("mimetype", "application/epub+zip".as_bytes()),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/t.xhtml", xhtml.as_bytes()),
        ] {
            w.start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            use std::io::Write as _;
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn write_epub(root: &Path, rel: &str, marker: &str) {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, minimal_epub(marker)).unwrap();
    }

    async fn test_setup() -> (tempfile::TempDir, Db, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        std::fs::create_dir_all(&root).unwrap();
        let cache = dir.path().join("cache");
        let db = Db::open(&dir.path().join("lib.sqlite")).await.unwrap();
        db.create_collection(
            "main",
            root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
        (dir, db, root, cache)
    }

    async fn clear_metadata(db: &Db) {
        sqlx::query(
            "UPDATE books SET title = '', title_sort = '', series_id = NULL,
             series_index = NULL, publisher_id = NULL, pubdate = NULL,
             language = NULL, description = NULL, source_rating = NULL",
        )
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query("DELETE FROM book_authors")
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query("DELETE FROM book_tags")
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query("DELETE FROM identifiers")
            .execute(db.pool())
            .await
            .unwrap();
    }

    async fn make_calibre_db(path: &Path, title1: &str, series1: &str) {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        let ddl = [
            "CREATE TABLE books (id INTEGER PRIMARY KEY, title TEXT, sort TEXT, timestamp TEXT, pubdate TEXT, series_index REAL, author_sort TEXT, icons TEXT, last_modified TEXT, path TEXT, languages TEXT, rating INTEGER, metadata_locked_json TEXT)",
            "CREATE TABLE authors (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
            "CREATE TABLE books_authors_link (id INTEGER PRIMARY KEY, book INTEGER, author INTEGER)",
            "CREATE TABLE tags (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
            "CREATE TABLE books_tags_link (id INTEGER PRIMARY KEY, book INTEGER, tag INTEGER)",
            "CREATE TABLE series (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
            "CREATE TABLE books_series_link (id INTEGER PRIMARY KEY, book INTEGER, series INTEGER)",
            "CREATE TABLE publishers (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
            "CREATE TABLE books_publishers_link (id INTEGER PRIMARY KEY, book INTEGER, publisher INTEGER)",
            "CREATE TABLE identifiers (id INTEGER PRIMARY KEY, book INTEGER, type TEXT, val TEXT)",
            "CREATE TABLE comments (id INTEGER PRIMARY KEY, book INTEGER, text TEXT)",
            "CREATE TABLE custom_columns (id INTEGER PRIMARY KEY, num INTEGER, name TEXT, label TEXT, datatype TEXT, is_multiple INTEGER, normalized INTEGER, editable INTEGER, display_in INTEGER)",
            "CREATE TABLE custom_column_1 (id INTEGER PRIMARY KEY, book INTEGER, val TEXT)",
        ];
        for s in ddl {
            sqlx::query(s).execute(&pool).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO authors (id, name, sort) VALUES (1, 'Frank Herbert', 'Herbert, Frank')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO tags (id, name, sort) VALUES (1, 'Sci-Fi', 'Sci-Fi')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO series (id, name, sort) VALUES (1, ?, ?)")
            .bind(series1)
            .bind(series1)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO publishers (id, name, sort) VALUES (1, 'Ace', 'Ace')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO books (id, title, sort, pubdate, series_index, author_sort, path, languages, rating, metadata_locked_json)
             VALUES (1, ?, 'dune', '1965-08-01', 1.0, 'Herbert, Frank', 'Herbert, Frank/Dune (1)', 'en', 8, '{}')",
        )
        .bind(title1)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO books (id, title, sort, pubdate, series_index, author_sort, path, languages, rating, metadata_locked_json)
             VALUES (2, 'Foundation', 'foundation', '1951-06-01', NULL, 'Asimov, Isaac', 'Asimov, Isaac/Foundation (3)', 'en', 0, NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        for (book, author) in [(1, 1)] {
            sqlx::query("INSERT INTO books_authors_link (book, author) VALUES (?, ?)")
                .bind(book)
                .bind(author)
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO books_tags_link (book, tag) VALUES (1, 1)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO books_series_link (book, series) VALUES (1, 1)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO books_publishers_link (book, publisher) VALUES (1, 1)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO identifiers (book, type, val) VALUES (1, 'isbn', '9780441007318')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO comments (book, text) VALUES (1, '<p>Desert planet.</p>')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO custom_columns (num, name, label, datatype, is_multiple) VALUES (1, 'Notes', 'notes', 'text', 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO custom_column_1 (book, val) VALUES (1, 'shelf A')")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }

    fn seed_two_books(root: &Path) {
        write_epub(root, "Herbert, Frank/Dune (1)/book1.epub", "one");
        write_epub(root, "Asimov, Isaac/Foundation (3)/book3.epub", "three");
    }

    async fn scan_and_clear(db: &Db, _root: &Path, cache: &Path) {
        let opts = test_opts(cache);
        scan_collection(db, "main", &opts).await.unwrap();
        clear_metadata(db).await;
    }

    async fn book_id_by_stem(db: &Db, raw: &str) -> i64 {
        let files = db.list_files_by_collection(1).await.unwrap();
        files
            .iter()
            .find(|f| f.rel_path_raw == raw)
            .map(|f| f.book_id)
            .unwrap()
    }

    #[tokio::test]
    async fn import_fills_empty_fields() {
        let (_d, db, root, cache) = test_setup().await;
        seed_two_books(&root);
        scan_and_clear(&db, &root, &cache).await;
        let calibre = _d.path().join("metadata.db");
        make_calibre_db(&calibre, "Dune", "Dune Saga").await;
        let before = std::fs::read(&calibre).unwrap();
        let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
            .await
            .unwrap();
        assert_eq!(rep.books_seen, 2);
        assert_eq!(rep.books_matched, 2);
        assert_eq!(rep.books_skipped, 0);
        assert!(rep.fields_filled > 5, "fields_filled={}", rep.fields_filled);
        let dune = db
            .get_book(book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await)
            .await
            .unwrap();
        assert_eq!(dune.title, "Dune");
        assert_eq!(dune.title_sort, "dune");
        assert_eq!(dune.series_index, Some(1.0));
        assert_eq!(dune.pubdate.as_deref(), Some("1965-08-01"));
        assert_eq!(dune.language.as_deref(), Some("en"));
        assert_eq!(dune.description.as_deref(), Some("<p>Desert planet.</p>"));
        assert_eq!(dune.source_rating, Some(4));
        assert!(dune.series_id.is_some());
        assert!(dune.publisher_id.is_some());
        let authors = db.count_book_authors(dune.id).await.unwrap();
        assert_eq!(authors, 1);
        let tags = db.count_book_tags(dune.id).await.unwrap();
        assert_eq!(tags, 1);
        assert!(
            db.identifier_exists(dune.id, "isbn", "9780441007318")
                .await
                .unwrap()
        );
        let values = db.list_field_values(dune.id).await.unwrap();
        assert!(
            values
                .iter()
                .any(|v| v.field_key == "calibre:notes" && v.value_json == "\"shelf A\""),
            "{values:?}"
        );
        let found = db.list_field_values(dune.id).await.unwrap();
        assert!(!found.is_empty());
        let idbons = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM field_definitions WHERE key = 'calibre:notes' AND type = 'text' AND owner = 'calibre'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(idbons, 1);
        let outbox = db.outbox_claim(100, 60, "w").await.unwrap();
        assert!(outbox.iter().any(|r| r.topic == "calibre.imported"));
        assert_eq!(
            std::fs::read(&calibre).unwrap(),
            before,
            "read-only violated"
        );
    }

    #[tokio::test]
    async fn empty_only_respected_on_rerun() {
        let (_d, db, root, cache) = test_setup().await;
        seed_two_books(&root);
        scan_and_clear(&db, &root, &cache).await;
        let calibre = _d.path().join("metadata.db");
        make_calibre_db(&calibre, "Dune", "Dune Saga").await;
        import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
            .await
            .unwrap();
        let dune_id = book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await;
        let before = db.get_book(dune_id).await.unwrap();
        // Change Calibre data and rerun: nothing already filled may change.
        {
            let opts = sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&calibre)
                .create_if_missing(false);
            let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
            sqlx::query("UPDATE books SET title = 'Dune (Changed)' WHERE id = 1")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("UPDATE books SET rating = 2 WHERE id = 1")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("UPDATE custom_column_1 SET val = 'shelf B' WHERE book = 1")
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        let rep2 = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
            .await
            .unwrap();
        assert_eq!(rep2.fields_filled, 0);
        let after = db.get_book(dune_id).await.unwrap();
        assert_eq!(after.title, before.title);
        assert_eq!(after.source_rating, before.source_rating);
        assert_eq!(db.count_book_authors(dune_id).await.unwrap(), 1);
        assert_eq!(db.count_book_tags(dune_id).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn locked_field_untouched_and_bad_lock_skips() {
        let (_d, db, root, cache) = test_setup().await;
        seed_two_books(&root);
        scan_and_clear(&db, &root, &cache).await;
        let dune_id = book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await;
        let found_id = book_id_by_stem(&db, "Asimov, Isaac/Foundation (3)/book3.epub").await;
        sqlx::query("UPDATE books SET title = 'Locked Title', metadata_locked_json = '[\"title\", \"description\"]' WHERE id = ?")
            .bind(dune_id)
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE books SET metadata_locked_json = '{\"foo\": 123}' WHERE id = ?")
            .bind(found_id)
            .execute(db.pool())
            .await
            .unwrap();
        let calibre = _d.path().join("metadata.db");
        make_calibre_db(&calibre, "Dune", "Dune Saga").await;
        let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
            .await
            .unwrap();
        assert_eq!(rep.books_seen, 2);
        assert_eq!(rep.books_matched, 1);
        assert_eq!(rep.books_skipped, 1);
        assert!(
            rep.warnings
                .iter()
                .any(|w| w.contains("metadata_locked_json"))
        );
        let dune = db.get_book(dune_id).await.unwrap();
        assert_eq!(dune.title, "Locked Title");
        // Locked book still received unlocked fields.
        assert!(dune.series_id.is_some());
        let found = db.get_book(found_id).await.unwrap();
        assert_eq!(found.title, "");
    }

    #[tokio::test]
    async fn dry_run_writes_nothing() {
        let (_d, db, root, cache) = test_setup().await;
        seed_two_books(&root);
        scan_and_clear(&db, &root, &cache).await;
        let calibre = _d.path().join("metadata.db");
        make_calibre_db(&calibre, "Dune", "Dune Saga").await;
        let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions { dry_run: true })
            .await
            .unwrap();
        assert_eq!(rep.books_matched, 2);
        assert!(rep.fields_filled > 0);
        let dune_id = book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await;
        let dune = db.get_book(dune_id).await.unwrap();
        assert_eq!(dune.title, "");
        assert_eq!(db.count_book_authors(dune_id).await.unwrap(), 0);
        assert!(db.list_field_values(dune_id).await.unwrap().is_empty());
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM field_definitions WHERE key = 'calibre:notes'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(n, 0, "dry run must not persist field definitions");
        let outbox = db.outbox_claim(100, 60, "w").await.unwrap();
        assert!(!outbox.iter().any(|r| r.topic == "calibre.imported"));
        // Real run then fills.
        let rep2 = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
            .await
            .unwrap();
        assert_eq!(rep2.books_matched, 2);
        assert_eq!(db.get_book(dune_id).await.unwrap().title, "Dune");
    }

    #[tokio::test]
    async fn ambiguous_match_skips_and_bad_db_bails() {
        let (_d, db, root, cache) = test_setup().await;
        write_epub(&root, "Shared/Title (1)/a.epub", "a");
        write_epub(&root, "Shared/Title (1)/b.epub", "b");
        {
            let opts = test_opts(&cache);
            scan_collection(&db, "main", &opts).await.unwrap();
        }
        let calibre = _d.path().join("metadata.db");
        make_calibre_db(&calibre, "Dune", "Dune Saga").await;
        {
            let opts = sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&calibre)
                .create_if_missing(false);
            let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
            sqlx::query("UPDATE books SET path = 'Shared/Title (1)' WHERE id = 1")
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
            .await
            .unwrap();
        assert!(rep.warnings.iter().any(|w| w.contains("ambiguous")));
        assert_eq!(rep.books_matched, 0);
        // Missing file and missing books table are hard errors.
        assert!(
            import_collection(
                &db,
                1,
                _d.path().join("nope.db").as_path(),
                &CalibreImportOptions::default()
            )
            .await
            .is_err()
        );
        let empty_db = _d.path().join("empty.db");
        {
            let opts = sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&empty_db)
                .create_if_missing(true);
            let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
            sqlx::query("CREATE TABLE other (id INTEGER)")
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        let err = import_collection(&db, 1, &empty_db, &CalibreImportOptions::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no 'books' table"));
    }

    #[test]
    fn locked_parser_shapes() {
        assert!(parse_locked("").unwrap().is_empty());
        assert!(parse_locked("null").unwrap().is_empty());
        assert!(parse_locked("{}").unwrap().is_empty());
        assert!(parse_locked("[]").unwrap().is_empty());
        assert!(
            parse_locked("[\"title\", \"series\"]")
                .unwrap()
                .contains("title")
        );
        assert!(
            parse_locked("{\"v\": 1, \"fields\": [\"title\"]}")
                .unwrap()
                .contains("title")
        );
        assert!(parse_locked("42").is_err());
        assert!(parse_locked("[123]").is_err());
        assert!(parse_locked("{\"foo\": 123}").is_err());
    }
}
