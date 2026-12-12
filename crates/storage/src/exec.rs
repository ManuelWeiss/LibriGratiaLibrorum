use crate::StorageError;
use crate::db_err;

/// Shared `Db`/`Tx` implementation of `ensure_author`.
pub(crate) async fn ensure_author_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    name: &str,
) -> Result<i64, StorageError> {
    ensure_named_on(
        &mut *ex,
        "INSERT OR IGNORE INTO authors (name, sort) VALUES (?, ?)",
        "SELECT id FROM authors WHERE name = ?",
        name,
        name,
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
