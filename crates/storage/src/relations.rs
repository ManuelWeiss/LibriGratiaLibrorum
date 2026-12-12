//! Author/tag/identifier links + `field_values` reads.

use crate::Db;
use crate::StorageError;
use crate::db_err;
use crate::exec_files::{insert_identifier_on, link_author_on, link_tag_on};

impl Db {
    pub async fn link_author(
        &self,
        book_id: i64,
        author_id: i64,
        position: i64,
    ) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        link_author_on(&mut conn, book_id, author_id, position).await
    }
    pub async fn link_tag(&self, book_id: i64, tag_id: i64) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        link_tag_on(&mut conn, book_id, tag_id).await
    }
    /// Author names for one book, in position order (detail DTO source;
    /// the list views use the `GROUP_CONCAT` string). Empty when the
    /// book has no authors.
    pub async fn book_author_names(&self, book_id: i64) -> Result<Vec<String>, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT a.name FROM book_authors ba
              JOIN authors a ON a.id = ba.author_id
              WHERE ba.book_id = ? ORDER BY ba.position, a.name",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(|(n,)| n).collect())
    }
    /// Tag names for one book, ordered by name (tags carry no position).
    pub async fn book_tag_names(&self, book_id: i64) -> Result<Vec<String>, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT t.name FROM book_tags bt
              JOIN tags t ON t.id = bt.tag_id
              WHERE bt.book_id = ? ORDER BY t.name",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(|(n,)| n).collect())
    }
    /// Identifiers for one book as (scheme, value) pairs, ordered by
    /// scheme then value (deterministic for detail DTOs).
    pub async fn book_identifiers(
        &self,
        book_id: i64,
    ) -> Result<Vec<(String, String)>, StorageError> {
        sqlx::query_as::<_, (String, String)>(
            "SELECT scheme, value FROM identifiers WHERE book_id = ? ORDER BY scheme, value",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
    pub async fn insert_identifier(
        &self,
        book_id: i64,
        scheme: &str,
        value: &str,
    ) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        insert_identifier_on(&mut conn, book_id, scheme, value).await
    }
}
