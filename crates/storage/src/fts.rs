//! FTS index rebuild + raw (scanner/clibre) FTS search + query escaping.

use crate::Db;
use crate::db_err;
use crate::{SearchHit, StorageError};

/// Quote each term so user input can never break FTS5 syntax.
/// Returns None for empty queries (match nothing rather than everything).
pub fn fts_escape(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" AND "))
    }
}

impl Db {
    pub async fn reindex_fts(&self) -> Result<u64, StorageError> {
        sqlx::query("DELETE FROM books_fts")
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        let r = sqlx::query(
            "INSERT INTO books_fts (rowid, title, authors, series, tags, description)
             SELECT b.id,
                    b.title,
                    COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id), ''),
                    COALESCE((SELECT s.name FROM series s WHERE s.id = b.series_id), ''),
                    COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = b.id), ''),
                    COALESCE(b.description, '')
             FROM books b",
        )
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected())
    }
    /// Search visible books. Callers pass collection ids the actor may read;
    /// an empty list matches nothing (never default to all).
    pub async fn search_books(
        &self,
        collection_ids: &[i64],
        query: &str,
        limit: i64,
    ) -> Result<Vec<SearchHit>, StorageError> {
        use sqlx::QueryBuilder;
        if collection_ids.is_empty() {
            return Ok(Vec::new());
        }
        let Some(fts) = fts_escape(query) else {
            return Ok(Vec::new());
        };
        let mut qb = QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT b.id AS book_id, b.title AS title, bm25(books_fts) AS rank,
                    snippet(books_fts, 4, '', '', ' … ', 24) AS snippet
             FROM books_fts
             JOIN books b ON b.id = books_fts.rowid
             WHERE books_fts MATCH ",
        );
        qb.push_bind(fts);
        qb.push(" AND EXISTS (SELECT 1 FROM book_files bf WHERE bf.book_id = b.id AND bf.status = 'present' AND bf.collection_id IN (");
        let mut sep = qb.separated(", ");
        for cid in collection_ids {
            sep.push_bind(*cid);
        }
        sep.push_unseparated(")) ORDER BY rank LIMIT ");
        qb.push_bind(limit);
        qb.build_query_as::<SearchHit>()
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }
}
