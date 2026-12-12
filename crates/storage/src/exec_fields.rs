use crate::StorageError;
use crate::db_err;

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
