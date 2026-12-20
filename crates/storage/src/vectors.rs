//! Semantic vectors (Phase B): vectors stored as a plain BLOB per chunk,
//! scored in Rust (cosine = dot of L2-normalized vectors).
//!
//! Why not sqlite-vec? The Step 0 compatibility spike (see the branch
//! report) found: `sqlite-vec` 0.1.9 compiles alongside sqlx 0.9 /
//! libsqlite3-sys 0.40 (no `links = "sqlite3"` conflict — it ships no
//! such dependency), but registering it requires calling the
//! `sqlite3_auto_extension` FFI function: unsafe code, forbidden
//! repo-wide (`unsafe_code = "forbid"`), with no safe wrapper in
//! sqlite-vec 0.1.10-alpha.4 and no auto-extension hook in sqlx 0.9.
//! BLOB + exact cosine has ZERO native deps and measures ~0.35 GB/s
//! end-to-end through SQLite on the reference box (fetch-bound, not
//! arithmetic-bound): 200k visible vectors ≈ 1.2 s, 2M ≈ 12 s. The
//! collection ACL is applied in SQL as part of the candidate fetch, so
//! the scan is over visible chunks only, and the FTS path keeps
//! returning instantly regardless.
//!
//! Hybrid mode fuses the top-40 FTS candidates and top-40 vector
//! candidates with Reciprocal Rank Fusion (k = 60) in Rust — UNION-style
//! semantics over two id lists, never a FULL OUTER JOIN (banned).

use crate::Db;
use crate::db_err;
use crate::{ChunkIndexState, StorageError, TextChunk};

/// Keyset page size for the vector candidate stream. Bounds one fetch_all
/// to 2048 rows × ~2 KB (≈4 MB) so a multi-GB vector table streams
/// without materializing in RAM, without pulling a futures-util dep.
const VECTOR_PAGE: i64 = 2048;

/// Storage type of the BLOB: little-endian f32, L2-normalized at write.
const BYTES_PER_FLOAT: usize = 4;

fn encode_vector(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * BYTES_PER_FLOAT);
    for f in v {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out
}

fn decode_vector(blob: &[u8], dims: usize) -> Option<Vec<f32>> {
    if blob.len() != dims * BYTES_PER_FLOAT {
        return None;
    }
    let (quads, _) = blob.as_chunks::<BYTES_PER_FLOAT>();
    let mut out = Vec::with_capacity(dims);
    for chunk in quads {
        let f = f32::from_le_bytes(*chunk);
        if !f.is_finite() {
            return None;
        }
        out.push(f);
    }
    Some(out)
}

/// 8-lane partial-dot: unwinding the FP reduction into independent
/// accumulators lets LLVM autovectorize (plain sequential addition is a
/// scalar reduction by float non-associativity). Slightly different
/// rounding than a single accumulator; cosine RANKING is unaffected.
#[inline]
fn dot8(q: &[f32], c: &[f32]) -> f32 {
    let mut a = [0f32; 8];
    let mut i = 0;
    while i + 8 <= c.len() {
        for k in 0..8 {
            a[k] += q[i + k] * c[i + k];
        }
        i += 8;
    }
    while i < c.len() {
        a[0] += q[i] * c[i];
        i += 1;
    }
    let mut s = a[0];
    for x in a.iter().skip(1) {
        s += x;
    }
    s
}

impl Db {
    /// Replace all chunks for one file, WITH vectors when `embeddings`
    /// is `Some` (each entry aligned by index with `chunks`). Single
    /// transaction: DELETE old chunks (FK cascade + trigger clear old
    /// vectors), INSERT new chunks + new vectors, upsert
    /// `chunk_index_state` with the embedding identity. `None` preserves
    /// the Phase A shape (no vectors, identity column = `None`).
    pub async fn index_file_chunks_with_vectors(
        &self,
        file_id: i64,
        fingerprint: &str,
        chunks: &[TextChunk],
        embeddings: Option<&[Vec<f32>]>,
        embedding_identity: Option<&str>,
    ) -> Result<(), StorageError> {
        if let Some(e) = embeddings
            && e.len() != chunks.len()
        {
            return Err(StorageError::Db(
                "embedding count does not match chunk count".to_string(),
            ));
        }
        // Vectors without an identity would be invisible to the
        // invalidation check (NULL means "never embedded"): refuse
        // rather than write un-findable vectors.
        if embeddings.is_some() && embedding_identity.is_none() {
            return Err(StorageError::Db(
                "embedding identity is required with vectors".to_string(),
            ));
        }
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        sqlx::query("DELETE FROM chunks WHERE file_id = ?")
            .bind(file_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        for (i, c) in chunks.iter().enumerate() {
            let r = sqlx::query(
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
            if let Some(e) = embeddings {
                let blob = encode_vector(&e[i]);
                sqlx::query("INSERT INTO chunk_vectors (chunk_id, embedding) VALUES (?, ?)")
                    .bind(r.last_insert_rowid())
                    .bind(blob)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
            }
        }
        sqlx::query(
            "INSERT INTO chunk_index_state (file_id, fingerprint, chunk_count, embedding_identity, indexed_at)
             VALUES (?, ?, ?, ?, datetime('now'))
             ON CONFLICT (file_id) DO UPDATE SET fingerprint = excluded.fingerprint,
                chunk_count = excluded.chunk_count, embedding_identity = excluded.embedding_identity,
                indexed_at = excluded.indexed_at",
        )
        .bind(file_id)
        .bind(fingerprint)
        .bind(chunks.len() as i64)
        .bind(embedding_identity)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    /// Full index state for one file (`None` = never indexed). Phase B
    /// callers compare BOTH columns: a fingerprint match with a different
    /// `embedding_identity` must NOT skip.
    pub async fn chunk_state(&self, file_id: i64) -> Result<Option<ChunkIndexState>, StorageError> {
        let r: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT fingerprint, embedding_identity FROM chunk_index_state WHERE file_id = ?",
        )
        .bind(file_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(r.map(|(fingerprint, embedding_identity)| ChunkIndexState {
            fingerprint: Some(fingerprint),
            embedding_identity,
        }))
    }

    /// Any vectors at all? (Server mode default needs this before the
    /// first hybrid request decides between hybrid and fulltext.)
    pub async fn has_vectors(&self) -> Result<bool, StorageError> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chunk_vectors")
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(n > 0)
    }

    /// Count of visible-clipped vectors (chunks of present files in
    /// readable collections): the `total` for semantic mode.
    pub async fn visible_vector_count(&self, collection_ids: &[i64]) -> Result<i64, StorageError> {
        if collection_ids.is_empty() {
            return Ok(0);
        }
        use sqlx::QueryBuilder;
        let mut qb = QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT COUNT(*) FROM chunk_vectors cv
             JOIN chunks c ON c.id = cv.chunk_id
             JOIN book_files bf ON bf.id = c.file_id AND bf.status = 'present'
             JOIN books b ON b.id = bf.book_id
             WHERE EXISTS (SELECT 1 FROM book_files bf2 WHERE bf2.book_id = b.id
                           AND bf2.status = 'present' AND bf2.collection_id IN (",
        );
        let mut sep = qb.separated(", ");
        for cid in collection_ids {
            sep.push_bind(*cid);
        }
        sep.push_unseparated("))");
        qb.build_query_scalar()
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    /// Top-k chunks by FTS (bm25, lower = better), ordered best-first.
    /// Collection ACL applied in SQL per the Phase A policy.
    pub async fn fts_candidates(
        &self,
        collection_ids: &[i64],
        query: &str,
        k: usize,
    ) -> Result<Vec<(i64, f64)>, StorageError> {
        use sqlx::QueryBuilder;
        let Some(fts) = crate::fts_escape(query) else {
            return Ok(Vec::new());
        };
        if collection_ids.is_empty() || k == 0 {
            return Ok(Vec::new());
        }
        let mut qb = QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT c.id AS chunk_id, bm25(chunks_fts) AS rank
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
        qb.push_bind(k as i64);
        let rows: Vec<(i64, f64)> = qb
            .build_query_as()
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(rows)
    }

    /// Top-k chunks by cosine similarity (higher = closer) over VISIBLE
    /// vectors. Authz is applied INSIDE the SQL candidate fetch
    /// (`EXISTS collection_access` — the Phase A policy), NOT after a
    /// LIMIT: a user with one collection scans only that collection's
    /// vectors, so one-collection users always get their own hits. No
    /// over-fetch and no empty-page-after-filter failure mode.
    ///
    /// Vectors stream out in keyset pages and score in Rust; only the
    /// bounded top-k heap is held in memory. Vectors whose blob width
    /// does not match the query width (stale model) are skipped.
    pub async fn vector_candidates(
        &self,
        collection_ids: &[i64],
        query_vec: &[f32],
        k: usize,
    ) -> Result<Vec<(i64, f64)>, StorageError> {
        if collection_ids.is_empty() || k == 0 || query_vec.is_empty() {
            return Ok(Vec::new());
        }
        use sqlx::QueryBuilder;
        let dims = query_vec.len();
        // Min-heap keyed by the score's ordered bits (+ chunk id as a
        // stable tiebreak, smaller id wins the tie).
        let mut heap: std::collections::BinaryHeap<(u32, std::cmp::Reverse<i64>)> =
            std::collections::BinaryHeap::new();
        let mut last_id: i64 = -1;
        loop {
            let mut qb = QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT cv.chunk_id AS chunk_id, cv.embedding AS embedding
                 FROM chunk_vectors cv
                 JOIN chunks c ON c.id = cv.chunk_id
                 JOIN book_files bf ON bf.id = c.file_id AND bf.status = 'present'
                 JOIN books b ON b.id = bf.book_id
                 WHERE cv.chunk_id > ",
            );
            qb.push_bind(last_id);
            qb.push(" AND EXISTS (SELECT 1 FROM book_files bf2 WHERE bf2.book_id = b.id AND bf2.status = 'present' AND bf2.collection_id IN (");
            let mut sep = qb.separated(", ");
            for cid in collection_ids {
                sep.push_bind(*cid);
            }
            sep.push_unseparated(")) ORDER BY cv.chunk_id LIMIT ");
            qb.push_bind(VECTOR_PAGE);
            let rows: Vec<(i64, Vec<u8>)> = qb
                .build_query_as()
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
            if rows.is_empty() {
                break;
            }
            for (chunk_id, blob) in rows {
                last_id = last_id.max(chunk_id);
                let Some(v) = decode_vector(&blob, dims) else {
                    continue;
                };
                let score = dot8(query_vec, &v);
                let key = score.to_bits();
                if heap.len() < k {
                    heap.push((key, std::cmp::Reverse(chunk_id)));
                } else if heap.peek().is_some_and(|(best, _)| key > *best) {
                    heap.pop();
                    heap.push((key, std::cmp::Reverse(chunk_id)));
                }
            }
        }
        let mut out: Vec<(i64, f64)> = heap
            .into_iter()
            .map(|(bits, std::cmp::Reverse(id))| (id, f32::from_bits(bits) as f64))
            .collect();
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        Ok(out)
    }
}
