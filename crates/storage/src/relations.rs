//! Author/tag/identifier links + `field_values` reads.

use std::collections::HashMap;

use crate::db_err;
use crate::exec_files::{insert_identifier_on, link_author_on, link_tag_on};
use crate::{AuthorRef, Db, StorageError};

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
    /// Author (name, sort) pairs for one book, in position order.
    /// Empty when the book has no authors. This is the lossless source
    /// for the detail DTO; the list views share the batch loader
    /// [`Self::authors_for_books`].
    pub async fn book_author_refs(&self, book_id: i64) -> Result<Vec<AuthorRef>, StorageError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT a.name, a.sort FROM book_authors ba
              JOIN authors a ON a.id = ba.author_id
              WHERE ba.book_id = ? ORDER BY ba.position, a.name",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows
            .into_iter()
            .map(|(name, sort)| AuthorRef { name, sort })
            .collect())
    }
    /// Author names for one book, in position order. Kept for the
    /// merge path (`replace_book_authors` takes names); new code
    /// should prefer [`Self::book_author_refs`].
    pub async fn book_author_names(&self, book_id: i64) -> Result<Vec<String>, StorageError> {
        Ok(self
            .book_author_refs(book_id)
            .await?
            .into_iter()
            .map(|a| a.name)
            .collect())
    }
    /// Batch author loader for a page of books: one query (`WHERE
    /// book_id IN (SELECT value FROM json_each(?))`, the same page-id
    /// pattern as `user_book_states_for_uuids`) returning each book's
    /// `(name, sort)` pairs in `book_authors.position` order. No N+1:
    /// callers attach the map to their already-fetched rows in Rust.
    /// Books with no authors are absent from the map (callers leave
    /// their empty vec).
    pub async fn authors_for_books(
        &self,
        book_ids: &[i64],
    ) -> Result<HashMap<i64, Vec<AuthorRef>>, StorageError> {
        if book_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids_json = serde_json::to_string(book_ids).unwrap_or_else(|_| "[]".to_string());
        let rows: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT ba.book_id, a.name, a.sort FROM book_authors ba
              JOIN authors a ON a.id = ba.author_id
              WHERE ba.book_id IN (SELECT value FROM json_each(?))
              ORDER BY ba.book_id, ba.position, a.name",
        )
        .bind(ids_json)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let mut map: HashMap<i64, Vec<AuthorRef>> = HashMap::new();
        for (book_id, name, sort) in rows {
            map.entry(book_id)
                .or_default()
                .push(AuthorRef { name, sort });
        }
        Ok(map)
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
