//! Shared `Db`/`Tx` connection executors (`*_on` helpers).
//!
//! One module: every `*_on` function takes `&mut SqliteConnection`
//! so `Db` (pool) and `Tx` (transaction) share implementations.
//! Grouped by area below: named-entity ensures, field helpers.

use crate::StorageError;
use crate::db_err;

/// Surname-aware sort key for an author name, computed at ingest.
///
/// - Inverted (already surname-first, Calibre-style "Last, First"): the
///   name is returned verbatim (trimmed). Detection is the brief's rule:
///   the first whitespace-delimited token ends with a comma (the
///   `", "` occurs before any other space), e.g. "Flanagan, John".
/// - Plain ("John Flanagan"): the last whitespace-delimited token moves
///   first, the remaining tokens keep their order, joined with single
///   spaces: "Flanagan John". Only the last token moves.
/// - Single word ("Plato"): the name is returned verbatim (trimmed).
///
/// Case is preserved (comparisons are case-insensitive in the client via
/// the existing collation, like `title_sort`); internal whitespace in
/// the plain form is collapsed to single spaces. Suffixes (Jr./III) are
/// deliberately not special-cased.
pub(crate) fn author_sort_key(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let first_token_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let first_token = &trimmed[..first_token_end];
    if first_token.ends_with(',') {
        return trimmed.to_string();
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.len() <= 1 {
        return trimmed.to_string();
    }
    let last = tokens[tokens.len() - 1];
    let rest = &tokens[..tokens.len() - 1];
    format!("{} {}", last, rest.join(" "))
}

/// Shared `Db`/`Tx` implementation of `ensure_author`.
pub(crate) async fn ensure_author_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    name: &str,
) -> Result<i64, StorageError> {
    let sort = author_sort_key(name);
    ensure_named_on(
        &mut *ex,
        "INSERT OR IGNORE INTO authors (name, sort) VALUES (?, ?)",
        "SELECT id FROM authors WHERE name = ?",
        name,
        &sort,
    )
    .await
}

/// Shared `Db`/`Tx` implementation of `ensure_series`.
pub(crate) async fn ensure_series_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    name: &str,
) -> Result<i64, StorageError> {
    ensure_named_on(
        &mut *ex,
        "INSERT OR IGNORE INTO series (name, sort) VALUES (?, ?)",
        "SELECT id FROM series WHERE name = ?",
        name,
        name,
    )
    .await
}

/// Shared `Db`/`Tx` implementation of `ensure_tag`.
pub(crate) async fn ensure_tag_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    name: &str,
) -> Result<i64, StorageError> {
    let insert = "INSERT OR IGNORE INTO tags (name) VALUES (?)";
    sqlx::query(insert)
        .bind(name)
        .execute(&mut *ex)
        .await
        .map_err(db_err)?;
    sqlx::query_scalar::<_, i64>("SELECT id FROM tags WHERE name = ?")
        .bind(name)
        .fetch_one(&mut *ex)
        .await
        .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `ensure_publisher`.
pub(crate) async fn ensure_publisher_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    name: &str,
) -> Result<i64, StorageError> {
    let insert = "INSERT OR IGNORE INTO publishers (name) VALUES (?)";
    sqlx::query(insert)
        .bind(name)
        .execute(&mut *ex)
        .await
        .map_err(db_err)?;
    sqlx::query_scalar::<_, i64>("SELECT id FROM publishers WHERE name = ?")
        .bind(name)
        .fetch_one(&mut *ex)
        .await
        .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `ensure_named`.
pub(crate) async fn ensure_named_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    insert_sql: &'static str,
    select_sql: &'static str,
    name: &str,
    sort: &str,
) -> Result<i64, StorageError> {
    // Callers pass literal SQL only (sqlx 0.9 enforces static SQL).
    sqlx::query(insert_sql)
        .bind(name)
        .bind(sort)
        .execute(&mut *ex)
        .await
        .map_err(db_err)?;
    sqlx::query_scalar::<_, i64>(select_sql)
        .bind(name)
        .fetch_one(&mut *ex)
        .await
        .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `ensure_field_definition`.
pub(crate) async fn ensure_field_definition_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    key: &str,
    label: &str,
    field_type: &str,
    multi: bool,
    owner: &str,
    config_json: &str,
) -> Result<i64, StorageError> {
    sqlx::query(
        "INSERT OR IGNORE INTO field_definitions (key, label, type, multi, owner, config_json)
             VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(key)
    .bind(label)
    .bind(field_type)
    .bind(multi)
    .bind(owner)
    .bind(config_json)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?;
    sqlx::query_scalar::<_, i64>("SELECT id FROM field_definitions WHERE key = ?")
        .bind(key)
        .fetch_one(&mut *ex)
        .await
        .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `count_book_authors`.
pub(crate) async fn count_book_authors_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    book_id: i64,
) -> Result<i64, StorageError> {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM book_authors WHERE book_id = ?")
        .bind(book_id)
        .fetch_one(&mut *ex)
        .await
        .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `count_book_tags`.
pub(crate) async fn count_book_tags_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    book_id: i64,
) -> Result<i64, StorageError> {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM book_tags WHERE book_id = ?")
        .bind(book_id)
        .fetch_one(&mut *ex)
        .await
        .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `has_field_value`.
pub(crate) async fn has_field_value_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    book_id: i64,
    field_id: i64,
) -> Result<bool, StorageError> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM field_values WHERE book_id = ? AND field_id = ?",
    )
    .bind(book_id)
    .bind(field_id)
    .fetch_one(&mut *ex)
    .await
    .map(|n: i64| n > 0)
    .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `identifier_exists`.
pub(crate) async fn identifier_exists_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    book_id: i64,
    scheme: &str,
    value: &str,
) -> Result<bool, StorageError> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM identifiers WHERE book_id = ? AND scheme = ? AND value = ?",
    )
    .bind(book_id)
    .bind(scheme)
    .bind(value)
    .fetch_one(&mut *ex)
    .await
    .map(|n: i64| n > 0)
    .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `insert_field_value`.
pub(crate) async fn insert_field_value_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    book_id: i64,
    field_id: i64,
    value_json: &str,
) -> Result<bool, StorageError> {
    let r = sqlx::query(
        "INSERT OR IGNORE INTO field_values (book_id, field_id, value_json) VALUES (?, ?, ?)",
    )
    .bind(book_id)
    .bind(field_id)
    .bind(value_json)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?;
    Ok(r.rows_affected() == 1)
}
