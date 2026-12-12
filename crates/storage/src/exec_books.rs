use crate::StorageError;
use crate::db_err;
use crate::exec::ensure_publisher_on;
use crate::exec::ensure_series_on;
use crate::{BookRow, new_uuid};

/// Bundled params for `insert_book_on` (avoids repeating the public
/// `Db`/`Tx::insert_book` many-argument signature in the shared impl).
pub(crate) struct BookInsert<'a> {
    pub(crate) title: &'a str,
    pub(crate) title_sort: &'a str,
    pub(crate) series: Option<&'a str>,
    pub(crate) series_index: Option<f64>,
    pub(crate) publisher: Option<&'a str>,
    pub(crate) language: Option<&'a str>,
    pub(crate) description: Option<&'a str>,
}

/// Bundled params for `update_book_metadata_on`.
pub(crate) struct BookUpdate<'a> {
    pub(crate) id: i64,
    pub(crate) title: &'a str,
    pub(crate) title_sort: &'a str,
    pub(crate) series: Option<&'a str>,
    pub(crate) series_index: Option<f64>,
    pub(crate) publisher: Option<&'a str>,
    pub(crate) language: Option<&'a str>,
    pub(crate) description: Option<&'a str>,
}

/// Bundled params for `patch_book_metadata_on`.
pub(crate) struct BookPatch<'a> {
    pub(crate) id: i64,
    pub(crate) title: &'a str,
    pub(crate) title_sort: &'a str,
    pub(crate) series: Option<&'a str>,
    pub(crate) series_index: Option<f64>,
    pub(crate) publisher: Option<&'a str>,
    pub(crate) pubdate: Option<&'a str>,
    pub(crate) language: Option<&'a str>,
    pub(crate) description: Option<&'a str>,
    pub(crate) source_rating: Option<i64>,
}

/// Shared `Db`/`Tx` implementation of `insert_book`.
pub(crate) async fn insert_book_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    p: BookInsert<'_>,
) -> Result<BookRow, StorageError> {
    let series_id = match p.series {
        Some(s) if !s.is_empty() => Some(ensure_series_on(&mut *ex, s).await?),
        _ => None,
    };
    let publisher_id = match p.publisher {
        Some(p2) if !p2.is_empty() => Some(ensure_publisher_on(&mut *ex, p2).await?),
        _ => None,
    };
    let uuid = new_uuid();
    let id = sqlx::query(
        "INSERT INTO books (uuid, title, title_sort, series_id, series_index,
                                publisher_id, language, description)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&uuid)
    .bind(p.title)
    .bind(p.title_sort)
    .bind(series_id)
    .bind(p.series_index)
    .bind(publisher_id)
    .bind(p.language)
    .bind(p.description)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?
    .last_insert_rowid();
    get_book_on(&mut *ex, id).await
}

/// Shared `Db`/`Tx` implementation of `get_book`.
pub(crate) async fn get_book_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    id: i64,
) -> Result<BookRow, StorageError> {
    sqlx::query_as::<_, BookRow>("SELECT * FROM books WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *ex)
        .await
        .map_err(db_err)?
        .ok_or_else(|| StorageError::NotFound(format!("book id {id}")))
}

/// Shared `Db`/`Tx` implementation of `update_book_metadata`.
pub(crate) async fn update_book_metadata_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    p: BookUpdate<'_>,
) -> Result<(), StorageError> {
    let series_id = match p.series {
        Some(s) if !s.is_empty() => Some(ensure_series_on(&mut *ex, s).await?),
        _ => None,
    };
    let publisher_id = match p.publisher {
        Some(p2) if !p2.is_empty() => Some(ensure_publisher_on(&mut *ex, p2).await?),
        _ => None,
    };
    sqlx::query(
        "UPDATE books SET title = ?, title_sort = ?, series_id = ?,
                              series_index = ?, publisher_id = ?, language = ?,
                              description = ?, updated_at = datetime('now')
             WHERE id = ?",
    )
    .bind(p.title)
    .bind(p.title_sort)
    .bind(series_id)
    .bind(p.series_index)
    .bind(publisher_id)
    .bind(p.language)
    .bind(p.description)
    .bind(p.id)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Shared `Db`/`Tx` implementation of `patch_book_metadata`.
pub(crate) async fn patch_book_metadata_on(
    ex: &mut sqlx::sqlite::SqliteConnection,
    p: BookPatch<'_>,
) -> Result<(), StorageError> {
    let series_id = match p.series {
        Some(s) if !s.is_empty() => Some(ensure_series_on(&mut *ex, s).await?),
        _ => None,
    };
    let publisher_id = match p.publisher {
        Some(p2) if !p2.is_empty() => Some(ensure_publisher_on(&mut *ex, p2).await?),
        _ => None,
    };
    sqlx::query(
        "UPDATE books SET title = ?, title_sort = ?, series_id = ?,
                              series_index = ?, publisher_id = ?, pubdate = ?,
                              language = ?, description = ?, source_rating = ?,
                              updated_at = datetime('now')
             WHERE id = ?",
    )
    .bind(p.title)
    .bind(p.title_sort)
    .bind(series_id)
    .bind(p.series_index)
    .bind(publisher_id)
    .bind(p.pubdate)
    .bind(p.language)
    .bind(p.description)
    .bind(p.source_rating)
    .bind(p.id)
    .execute(&mut *ex)
    .await
    .map_err(db_err)?;
    Ok(())
}
