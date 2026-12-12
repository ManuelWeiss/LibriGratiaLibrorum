use crate::StorageError;
use crate::db_err;
use crate::{BookFileRow, new_uuid};

/// Shared `Db`/`Tx` implementation of `get_file`.
pub(crate) async fn get_file_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    id: i64,
) -> Result<BookFileRow, StorageError> {
    sqlx::query_as::<_, BookFileRow>("SELECT * FROM book_files WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *ex)
        .await
        .map_err(db_err)?
        .ok_or_else(|| StorageError::NotFound(format!("file id {id}")))
}

/// Bundled params for `insert_file_on` (avoids repeating the public
/// `Db`/`Tx::insert_file` many-argument signature in the shared impl).
pub(crate) struct FileInsert<'a> {
    pub(crate) book_id: i64,
    pub(crate) collection_id: i64,
    pub(crate) raw: &'a str,
    pub(crate) norm: &'a str,
    pub(crate) format: &'a str,
    pub(crate) size: i64,
    pub(crate) mtime_ns: i64,
    pub(crate) fingerprint: &'a str,
    pub(crate) content_hash: Option<&'a str>,
}

/// Shared `Db`/`Tx` implementation of `insert_file`.
pub(crate) async fn insert_file_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    p: FileInsert<'_>,
) -> Result<BookFileRow, StorageError> {
    let uuid = new_uuid();
    let id = sqlx::query(
        "INSERT INTO book_files (uuid, book_id, collection_id, rel_path_raw,
                                     rel_path_norm, format, size, mtime_ns,
                                     fingerprint, content_hash)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&uuid)
    .bind(p.book_id)
    .bind(p.collection_id)
    .bind(p.raw)
    .bind(p.norm)
    .bind(p.format)
    .bind(p.size)
    .bind(p.mtime_ns)
    .bind(p.fingerprint)
    .bind(p.content_hash)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?
    .last_insert_rowid();
    get_file_on(&mut *ex, id).await
}

/// Shared `Db`/`Tx` implementation of `update_file_format`.
pub(crate) async fn update_file_format_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    id: i64,
    format: &str,
) -> Result<(), StorageError> {
    sqlx::query("UPDATE book_files SET format = ? WHERE id = ?")
        .bind(format)
        .bind(id)
        .execute(&mut *ex)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Shared `Db`/`Tx` implementation of `set_file_present`.
pub(crate) async fn set_file_present_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    id: i64,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE book_files SET status = 'present', missing_since = NULL,
                                   last_seen_at = datetime('now')
             WHERE id = ?",
    )
    .bind(id)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Shared `Db`/`Tx` implementation of `find_present_by_hash`.
pub(crate) async fn find_present_by_hash_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    collection_id: i64,
    hash: &str,
) -> Result<Vec<BookFileRow>, StorageError> {
    sqlx::query_as::<_, BookFileRow>(
        "SELECT * FROM book_files
             WHERE collection_id = ? AND content_hash = ? AND status = 'present'",
    )
    .bind(collection_id)
    .bind(hash)
    .fetch_all(&mut *ex)
    .await
    .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `touch_file`.
pub(crate) async fn touch_file_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    id: i64,
) -> Result<(), StorageError> {
    sqlx::query("UPDATE book_files SET last_seen_at = datetime('now') WHERE id = ?")
        .bind(id)
        .execute(&mut *ex)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Shared `Db`/`Tx` implementation of `update_file_paths`.
pub(crate) async fn update_file_paths_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    id: i64,
    raw: &str,
    norm: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE book_files SET rel_path_raw = ?, rel_path_norm = ?,
                                   status = 'present', missing_since = NULL,
                                   last_seen_at = datetime('now')
             WHERE id = ?",
    )
    .bind(raw)
    .bind(norm)
    .bind(id)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?;
    Ok(())
}
