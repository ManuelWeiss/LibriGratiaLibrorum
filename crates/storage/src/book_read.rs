//! Book read helpers: writability, file lists, user state, assets, scalar patch.

use crate::Db;
use crate::db_err;
use crate::exec_books::{BookPatch, patch_book_metadata_on};
use crate::{BookAssetRow, BookFileRow, ShelfBookRow, StorageError, UserBookStateRow};

impl Db {
    /// True when the actor may edit this book: write on >=1 collection
    /// holding a `present` file of the (non-hidden) book. Admins: any
    /// present file. Callers check visibility first and answer
    /// invisible/nonexistent/hidden uniformly as 404.
    pub async fn book_is_writable(
        &self,
        user_id: i64,
        is_admin: bool,
        book_uuid: &str,
    ) -> Result<bool, StorageError> {
        if is_admin {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                 JOIN book_files bf ON bf.book_id = b.id
                 WHERE b.uuid = ? AND b.hidden = 0 AND bf.status = 'present'",
            )
            .bind(book_uuid)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            Ok(n > 0)
        } else {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                 JOIN book_files bf ON bf.book_id = b.id
                 JOIN collection_access ca ON ca.collection_id = bf.collection_id
                 WHERE b.uuid = ? AND b.hidden = 0 AND bf.status = 'present'
                   AND ca.user_id = ? AND ca.level = 'write'",
            )
            .bind(book_uuid)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            Ok(n > 0)
        }
    }
    /// All files (any status) of one book, ordered by file id. Used by
    /// merge/split to compute the affected-collection write set and the
    /// file partition (present vs missing) — the visible-book queries
    /// only ever return `present` files, so this is deliberately broader.
    pub async fn list_book_files(&self, book_id: i64) -> Result<Vec<BookFileRow>, StorageError> {
        sqlx::query_as::<_, BookFileRow>("SELECT * FROM book_files WHERE book_id = ? ORDER BY id")
            .bind(book_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }
    /// True when the actor holds `write` on *every* collection in
    /// `collection_ids` (merge/split gate, plan section 7). Admins: true.
    /// An empty set is never writable (fail closed): a book with no
    /// files is invisible, so callers must not reach this with an empty
    /// set, and an empty set must not silently pass.
    pub async fn all_collections_writable(
        &self,
        user_id: i64,
        is_admin: bool,
        collection_ids: &[i64],
    ) -> Result<bool, StorageError> {
        if is_admin {
            return Ok(true);
        }
        if collection_ids.is_empty() {
            return Ok(false);
        }
        let mut ids: Vec<i64> = collection_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM collection_access
              WHERE user_id = ? AND level = 'write' AND collection_id IN (SELECT value FROM json_each(?))",
        )
        .bind(user_id)
        .bind(serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string()))
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(n as usize == ids.len())
    }
    /// All `user_book_state` rows for the given books (merge input:
    /// most-recent-wins per user is computed by the server from
    /// `updated_at`).
    pub async fn list_user_book_states(
        &self,
        book_ids: &[i64],
    ) -> Result<Vec<UserBookStateRow>, StorageError> {
        if book_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids_json = serde_json::to_string(book_ids).unwrap_or_else(|_| "[]".to_string());
        sqlx::query_as::<_, UserBookStateRow>(
            "SELECT user_id, book_id, status, rating, progress_json, updated_at
               FROM user_book_state WHERE book_id IN (SELECT value FROM json_each(?))
               ORDER BY user_id, updated_at",
        )
        .bind(ids_json)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
    /// All `shelf_books` rows naming the given books (merge input:
    /// shelf union is applied by the transaction).
    pub async fn list_shelf_books_for_books(
        &self,
        book_ids: &[i64],
    ) -> Result<Vec<ShelfBookRow>, StorageError> {
        if book_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids_json = serde_json::to_string(book_ids).unwrap_or_else(|_| "[]".to_string());
        sqlx::query_as::<_, ShelfBookRow>(
            "SELECT shelf_id, book_id, position FROM shelf_books
              WHERE book_id IN (SELECT value FROM json_each(?))
              ORDER BY shelf_id, position",
        )
        .bind(ids_json)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
    /// All assets of one book (split input: assets whose source file
    /// moves are transferred to the new book).
    pub async fn list_book_assets(&self, book_id: i64) -> Result<Vec<BookAssetRow>, StorageError> {
        sqlx::query_as::<_, BookAssetRow>(
            "SELECT book_id, kind, variant, path, source_file_id
               FROM book_assets WHERE book_id = ? ORDER BY kind, variant",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
    /// Full scalar metadata patch (HTTP edit path): writes every scalar
    /// book column, resolving series/publisher names to ids (empty name
    /// clears). Callers (server) check visibility, write access, and
    /// locked fields before calling; this method itself is unguarded.
    #[allow(clippy::too_many_arguments)]
    pub async fn patch_book_metadata(
        &self,
        id: i64,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        pubdate: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
        source_rating: Option<i64>,
    ) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        patch_book_metadata_on(
            &mut conn,
            BookPatch {
                id,
                title,
                title_sort,
                series,
                series_index,
                publisher,
                pubdate,
                language,
                description,
                source_rating,
            },
        )
        .await
    }
}
