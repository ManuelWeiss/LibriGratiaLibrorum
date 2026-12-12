//! Per-user shelves (own rows only) + visible shelf books.

use crate::Db;
use crate::db_err;
use crate::{ShelfRow, ShelfWithCount, StorageError, new_uuid};

impl Db {
    pub async fn create_shelf(
        &self,
        user_id: i64,
        name: &str,
        shared: bool,
    ) -> Result<ShelfRow, StorageError> {
        let uuid = new_uuid();
        let id =
            sqlx::query("INSERT INTO shelves (uuid, user_id, name, shared) VALUES (?, ?, ?, ?)")
                .bind(&uuid)
                .bind(user_id)
                .bind(name)
                .bind(shared)
                .execute(&self.pool)
                .await
                .map_err(db_err)?
                .last_insert_rowid();
        sqlx::query_as::<_, ShelfRow>("SELECT * FROM shelves WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }
    /// Own shelves only, with the count of *visible* books on each
    /// (post-filter, so a shelf count cannot leak book existence after
    /// access is revoked). `is_admin` only widens the book-visibility
    /// test, never shelf ownership.
    pub async fn list_shelves(
        &self,
        user_id: i64,
        is_admin: bool,
    ) -> Result<Vec<ShelfWithCount>, StorageError> {
        if is_admin {
            sqlx::query_as::<_, ShelfWithCount>(
                "SELECT s.id, s.uuid, s.user_id, s.name, s.shared,
                        (SELECT COUNT(*) FROM shelf_books sb
                          JOIN books b ON b.id = sb.book_id
                         WHERE sb.shelf_id = s.id AND b.hidden = 0 AND EXISTS (
                               SELECT 1 FROM book_files bf
                                WHERE bf.book_id = b.id AND bf.status = 'present')) AS book_count
                 FROM shelves s WHERE s.user_id = ? ORDER BY s.name, s.id",
            )
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as::<_, ShelfWithCount>(
                "SELECT s.id, s.uuid, s.user_id, s.name, s.shared,
                        (SELECT COUNT(*) FROM shelf_books sb
                          JOIN books b ON b.id = sb.book_id
                         WHERE sb.shelf_id = s.id AND b.hidden = 0 AND EXISTS (
                               SELECT 1 FROM book_files bf
                                 JOIN collection_access ca ON ca.collection_id = bf.collection_id
                                WHERE bf.book_id = b.id AND bf.status = 'present'
                                  AND ca.user_id = ? AND ca.level IN ('read', 'write'))) AS book_count
                 FROM shelves s WHERE s.user_id = ? ORDER BY s.name, s.id",
            )
            .bind(user_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        }
    }
    pub async fn get_shelf(
        &self,
        user_id: i64,
        is_admin: bool,
        shelf_uuid: &str,
    ) -> Result<Option<ShelfWithCount>, StorageError> {
        let list = self.list_shelves(user_id, is_admin).await?;
        Ok(list.into_iter().find(|s| s.uuid == shelf_uuid))
    }
}
