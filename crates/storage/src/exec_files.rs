use crate::BookFileRow;
use crate::StorageError;
use crate::db_err;

/// Shared `Db`/`Tx` implementation of `upsert_asset`.
pub(crate) async fn upsert_asset_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    book_id: i64,
    kind: &str,
    variant: &str,
    path: &str,
    source_file_id: Option<i64>,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO book_assets (book_id, kind, variant, path, source_file_id)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (book_id, kind, variant)
             DO UPDATE SET path = excluded.path, source_file_id = excluded.source_file_id",
    )
    .bind(book_id)
    .bind(kind)
    .bind(variant)
    .bind(path)
    .bind(source_file_id)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Shared `Db`/`Tx` implementation of `insert_identifier`.
pub(crate) async fn insert_identifier_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    book_id: i64,
    scheme: &str,
    value: &str,
) -> Result<(), StorageError> {
    sqlx::query("INSERT OR IGNORE INTO identifiers (book_id, scheme, value) VALUES (?, ?, ?)")
        .bind(book_id)
        .bind(scheme)
        .bind(value)
        .execute(&mut *ex)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Shared `Db`/`Tx` implementation of `link_author`.
pub(crate) async fn link_author_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    book_id: i64,
    author_id: i64,
    position: i64,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT OR IGNORE INTO book_authors (book_id, author_id, position) VALUES (?, ?, ?)",
    )
    .bind(book_id)
    .bind(author_id)
    .bind(position)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Shared `Db`/`Tx` implementation of `link_tag`.
pub(crate) async fn link_tag_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    book_id: i64,
    tag_id: i64,
) -> Result<(), StorageError> {
    sqlx::query("INSERT OR IGNORE INTO book_tags (book_id, tag_id) VALUES (?, ?)")
        .bind(book_id)
        .bind(tag_id)
        .execute(&mut *ex)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Shared `Db`/`Tx` implementation of `list_files_by_collection`.
pub(crate) async fn list_files_by_collection_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    collection_id: i64,
) -> Result<Vec<BookFileRow>, StorageError> {
    sqlx::query_as::<_, BookFileRow>(
        "SELECT * FROM book_files WHERE collection_id = ? ORDER BY rel_path_raw",
    )
    .bind(collection_id)
    .fetch_all(&mut *ex)
    .await
    .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of `mark_missing`.
pub(crate) async fn mark_missing_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    ids: &[i64],
) -> Result<u64, StorageError> {
    let mut n = 0;
    for id in ids {
        let r = sqlx::query(
            "UPDATE book_files SET status = 'missing', missing_since = datetime('now')
                 WHERE id = ? AND status = 'present'",
        )
        .bind(id)
        .execute(&mut *ex)
        .await
        .map_err(db_err)?;
        n += r.rows_affected();
    }
    Ok(n)
}

/// Shared `Db`/`Tx` implementation of `refresh_file`.
pub(crate) async fn refresh_file_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    id: i64,
    size: i64,
    mtime_ns: i64,
    fingerprint: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE book_files SET size = ?, mtime_ns = ?, fingerprint = ?,
                                   status = 'present', missing_since = NULL,
                                   last_seen_at = datetime('now')
             WHERE id = ?",
    )
    .bind(size)
    .bind(mtime_ns)
    .bind(fingerprint)
    .bind(id)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Shared `Db`/`Tx` implementation of `set_file_hash`.
pub(crate) async fn set_file_hash_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    id: i64,
    hash: &str,
) -> Result<(), StorageError> {
    sqlx::query("UPDATE book_files SET content_hash = ? WHERE id = ?")
        .bind(hash)
        .bind(id)
        .execute(&mut *ex)
        .await
        .map_err(db_err)?;
    Ok(())
}
