//! Transactional author/tag/identifier replacement + asset upserts.

use crate::StorageError;
use crate::Tx;
use crate::db_err;
use crate::exec_files::{insert_identifier_on, link_author_on, link_tag_on, upsert_asset_on};

impl<'c> Tx<'c> {
    /// Full relation replacement for the HTTP edit path (authors).
    /// Replaces the book's author set with `names` in order (position =
    /// index). An empty slice clears all authors. Callers (server) check
    /// visibility, write access, and locked fields before calling; this
    /// method itself is unguarded. FTS is kept in sync by the
    /// `book_authors` triggers.
    pub async fn replace_book_authors(
        &mut self,
        book_id: i64,
        names: &[String],
    ) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM book_authors WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        for (pos, name) in names
            .iter()
            .enumerate()
            .map(|(i, n)| (i as i64, n.trim()))
            .filter(|(_, n)| !n.is_empty())
        {
            let aid = self.ensure_author(name).await?;
            sqlx::query(
                "INSERT OR IGNORE INTO book_authors (book_id, author_id, position) VALUES (?, ?, ?)",
            )
            .bind(book_id)
            .bind(aid)
            .bind(pos)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }
    /// Full relation replacement for the HTTP edit path (tags). Same
    /// replace semantics as [`Self::replace_book_authors`]; tags carry
    /// no position, so order at rest is by name.
    pub async fn replace_book_tags(
        &mut self,
        book_id: i64,
        names: &[String],
    ) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM book_tags WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            let tid = self.ensure_tag(name).await?;
            sqlx::query("INSERT OR IGNORE INTO book_tags (book_id, tag_id) VALUES (?, ?)")
                .bind(book_id)
                .bind(tid)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        Ok(())
    }
    /// Full relation replacement for the HTTP edit path (identifiers).
    /// Replaces the book's (scheme, value) set. An empty slice clears all
    /// identifiers. Schemes/values are already validated by the server
    /// (non-empty, capped); empty pairs are skipped here as a safety net.
    pub async fn replace_book_identifiers(
        &mut self,
        book_id: i64,
        pairs: &[(String, String)],
    ) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM identifiers WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        for (scheme, value) in pairs
            .iter()
            .map(|(s, v)| (s.trim(), v.trim()))
            .filter(|(s, v)| !s.is_empty() && !v.is_empty())
        {
            sqlx::query(
                "INSERT OR IGNORE INTO identifiers (book_id, scheme, value) VALUES (?, ?, ?)",
            )
            .bind(book_id)
            .bind(scheme)
            .bind(value)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }
    pub async fn link_author(
        &mut self,
        book_id: i64,
        author_id: i64,
        position: i64,
    ) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        link_author_on(conn, book_id, author_id, position).await
    }
    pub async fn link_tag(&mut self, book_id: i64, tag_id: i64) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        link_tag_on(conn, book_id, tag_id).await
    }
    pub async fn insert_identifier(
        &mut self,
        book_id: i64,
        scheme: &str,
        value: &str,
    ) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        insert_identifier_on(conn, book_id, scheme, value).await
    }
    pub async fn upsert_asset(
        &mut self,
        book_id: i64,
        kind: &str,
        variant: &str,
        path: &str,
        source_file_id: Option<i64>,
    ) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        upsert_asset_on(conn, book_id, kind, variant, path, source_file_id).await
    }
}
