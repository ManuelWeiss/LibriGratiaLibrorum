use crate::BookFileRow;
use crate::StorageError;
use crate::db_err;
use crate::new_uuid;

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

/// Shared `Db`/`Tx` implementation of the path lookups the transfer
/// resolver uses (dest-side row at the alias path). Raw lookup first
/// (every row in the collection is keyed by raw); the norm lookup
/// catches an NFC-colliding alias the raw lookup misses.
pub(crate) async fn file_at_path_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    collection_id: i64,
    raw: &str,
) -> Result<Option<BookFileRow>, StorageError> {
    sqlx::query_as::<_, BookFileRow>(
        "SELECT * FROM book_files WHERE collection_id = ? AND rel_path_raw = ?",
    )
    .bind(collection_id)
    .bind(raw)
    .fetch_optional(&mut *ex)
    .await
    .map_err(db_err)
}

/// Shared `Db`/`Tx` implementation of the norm path lookup (see
/// [`file_at_path_on`]).
pub(crate) async fn file_at_norm_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    collection_id: i64,
    norm: &str,
) -> Result<Option<BookFileRow>, StorageError> {
    sqlx::query_as::<_, BookFileRow>(
        "SELECT * FROM book_files WHERE collection_id = ? AND rel_path_norm = ?",
    )
    .bind(collection_id)
    .bind(norm)
    .fetch_optional(&mut *ex)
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
