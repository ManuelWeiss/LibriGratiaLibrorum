//! Full-text chunks (Phase A): file-keyed chunks + external-content FTS5.
//!
//! Chunks key off `book_files.id` (not the book): a second edition must
//! never overwrite the first edition's index. Authz mirrors
//! [`crate::fts::search_books`]: callers pass the collection ids the
//! actor may read; an empty list matches nothing (never everything).

use crate::Db;
use crate::db_err;
use crate::fts_escape;
use crate::{StorageError, TextChunk, TextHit};

impl Db {
    /// Replace all chunks for one file in a single transaction: DELETE
    /// existing chunks, INSERT new rows (triggers keep `chunks_fts` in
    /// sync), upsert `chunk_index_state`. Idempotent by fingerprint:
    /// callers skip when the stored fingerprint already matches.
    pub async fn index_file_chunks(
        &self,
        file_id: i64,
        fingerprint: &str,
        chunks: &[TextChunk],
    ) -> Result<(), StorageError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        sqlx::query("DELETE FROM chunks WHERE file_id = ?")
            .bind(file_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        for c in chunks {
            sqlx::query(
                "INSERT INTO chunks (file_id, chapter_title, location, chunk_index, content)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(file_id)
            .bind(c.chapter_title.as_deref())
            .bind(&c.location)
            .bind(c.chunk_index)
            .bind(&c.content)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        sqlx::query(
            "INSERT INTO chunk_index_state (file_id, fingerprint, chunk_count, indexed_at)
             VALUES (?, ?, ?, datetime('now'))
             ON CONFLICT (file_id) DO UPDATE SET fingerprint = excluded.fingerprint,
                chunk_count = excluded.chunk_count, indexed_at = excluded.indexed_at",
        )
        .bind(file_id)
        .bind(fingerprint)
        .bind(chunks.len() as i64)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    /// Stored index fingerprint for one file (`None` = never indexed).
    pub async fn chunk_state_fingerprint(
        &self,
        file_id: i64,
    ) -> Result<Option<String>, StorageError> {
        let r: Option<String> =
            sqlx::query_scalar("SELECT fingerprint FROM chunk_index_state WHERE file_id = ?")
                .bind(file_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(db_err)?;
        Ok(r)
    }

    /// Full-text search over visible books. `collection_ids` are the
    /// collections the actor may read; empty matches nothing. Returns
    /// `(hits, total)` where `total` is the whole post-filter match
    /// count before pagination.
    pub async fn search_text(
        &self,
        collection_ids: &[i64],
        query: &str,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<TextHit>, i64), StorageError> {
        use sqlx::QueryBuilder;
        if collection_ids.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let Some(fts) = fts_escape(query) else {
            return Ok((Vec::new(), 0));
        };
        let mut total_qb = QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT COUNT(*) FROM chunks_fts
              JOIN chunks c ON c.id = chunks_fts.rowid
              JOIN book_files bf ON bf.id = c.file_id AND bf.status = 'present'
              JOIN books b ON b.id = bf.book_id
              WHERE chunks_fts MATCH ",
        );
        total_qb.push_bind(&fts);
        total_qb.push(" AND EXISTS (SELECT 1 FROM book_files bf2 WHERE bf2.book_id = b.id AND bf2.status = 'present' AND bf2.collection_id IN (");
        let mut sep = total_qb.separated(", ");
        for cid in collection_ids {
            sep.push_bind(*cid);
        }
        sep.push_unseparated("))");
        let total: i64 = total_qb
            .build_query_scalar()
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;

        let mut qb = QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT b.uuid AS book_uuid, b.title AS book_title, bf.id AS file_id,
                     bf.uuid AS file_uuid, c.chapter_title AS chapter_title,
                     c.location AS location,
                     snippet(chunks_fts, 0, '<b>', '</b>', ' … ', 24) AS snippet,
                     bm25(chunks_fts) AS rank
              FROM chunks_fts
              JOIN chunks c ON c.id = chunks_fts.rowid
              JOIN book_files bf ON bf.id = c.file_id AND bf.status = 'present'
              JOIN books b ON b.id = bf.book_id
              WHERE chunks_fts MATCH ",
        );
        qb.push_bind(&fts);
        qb.push(" AND EXISTS (SELECT 1 FROM book_files bf2 WHERE bf2.book_id = b.id AND bf2.status = 'present' AND bf2.collection_id IN (");
        let mut sep = qb.separated(", ");
        for cid in collection_ids {
            sep.push_bind(*cid);
        }
        sep.push_unseparated(")) ORDER BY rank, c.chunk_index LIMIT ");
        qb.push_bind(limit);
        qb.push(" OFFSET ");
        qb.push_bind(offset);
        let hits: Vec<TextHit> = qb
            .build_query_as::<TextHit>()
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        Ok((hits, total))
    }
}
