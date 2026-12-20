//! Text search orchestration (Phase B): FTS/vector candidates are
//! produced by [`crate::Db`] in `vectors`, then fused here (RRF) and
//! assembled into hits. See `vectors` for the sqlite-vec spike background
//! and the measured brute-force cost.

use crate::Db;
use crate::db_err;
use crate::{StorageError, TextSearchHit, TextSearchMode};
use std::collections::HashMap;

/// Reciprocal Rank Fusion constant (brief: k = 60).
pub const RRF_K: f64 = 60.0;

/// Per-source shortlist size for hybrid fusion (brief: top-40).
pub const RRF_TOP: usize = 40;

impl Db {
    /// Metadata + snippet rows for an arbitrary chunk id set (authz
    /// re-checked in SQL even though the ids were already filtered when
    /// produced — defense in depth). `snippet` is the FTS5 snippet for
    /// chunks that matched FTS (the `<b>` highlight, Phase A contract)
    /// when `fts_query` is `Some` and the chunk matched it; otherwise a
    /// plain 240-char content excerpt with NO markup. Both are pure data.
    async fn text_hits_for_ids(
        &self,
        collection_ids: &[i64],
        ids: &[i64],
        fts_query: Option<&str>,
    ) -> Result<HashMap<i64, (String, TextHitLike)>, StorageError> {
        if ids.is_empty() || collection_ids.is_empty() {
            return Ok(HashMap::new());
        }
        use sqlx::QueryBuilder;
        let mut qb = QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT c.id AS chunk_id, b.uuid AS book_uuid, b.title AS book_title,
                    bf.id AS file_id, bf.uuid AS file_uuid,
                    c.chapter_title AS chapter_title, c.location AS location,
                    substr(c.content, 1, 240) AS excerpt
             FROM chunks c
             JOIN book_files bf ON bf.id = c.file_id AND bf.status = 'present'
             JOIN books b ON b.id = bf.book_id
             WHERE c.id IN (",
        );
        let mut sep = qb.separated(", ");
        for id in ids {
            sep.push_bind(*id);
        }
        sep.push_unseparated(") AND EXISTS (SELECT 1 FROM book_files bf2 WHERE bf2.book_id = b.id AND bf2.status = 'present' AND bf2.collection_id IN (");
        let mut sep = qb.separated(", ");
        for cid in collection_ids {
            sep.push_bind(*cid);
        }
        sep.push_unseparated("))");
        let rows: Vec<ChunkMetaRow> = qb
            .build_query_as()
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        // FTS snippets for this id set (only ids that ACTUALLY match).
        let mut snippets: HashMap<i64, String> = HashMap::new();
        if let Some(fts) = fts_query.and_then(crate::fts_escape) {
            let mut sq = QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT c.id AS chunk_id,
                        snippet(chunks_fts, 0, '<b>', '</b>', ' … ', 24) AS snippet
                 FROM chunks_fts
                 JOIN chunks c ON c.id = chunks_fts.rowid
                 WHERE chunks_fts MATCH ",
            );
            sq.push_bind(&fts);
            sq.push(" AND c.id IN (");
            let mut sep = sq.separated(", ");
            for id in ids {
                sep.push_bind(*id);
            }
            sep.push_unseparated(")");
            let srows: Vec<(i64, String)> = sq
                .build_query_as()
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
            for (id, s) in srows {
                snippets.insert(id, s);
            }
        }
        let mut out = HashMap::with_capacity(rows.len());
        for r in rows {
            let snippet = if let Some(s) = snippets.remove(&r.chunk_id) {
                s
            } else {
                r.excerpt
            };
            out.insert(
                r.chunk_id,
                (
                    snippet,
                    TextHitLike {
                        book_uuid: r.book_uuid,
                        book_title: r.book_title,
                        file_id: r.file_id,
                        file_uuid: r.file_uuid,
                        chapter_title: r.chapter_title,
                        location: r.location,
                    },
                ),
            );
        }
        Ok(out)
    }

    /// Unified text search over all three modes. `query_vec` is required
    /// for semantic/hybrid (`None` behaves as "no vector side": hybrid
    /// silently becomes FTS-ranked, semantic returns nothing, never an
    /// error — the server decides the effective mode and reports it back).
    pub async fn search_text_full(
        &self,
        collection_ids: &[i64],
        query: &str,
        query_vec: Option<&[f32]>,
        mode: TextSearchMode,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<TextSearchHit>, i64), StorageError> {
        let limit = limit.max(1) as usize;
        let offset = offset.max(0) as usize;
        match mode {
            TextSearchMode::Fulltext => {
                let (hits, total) = self
                    .search_text(collection_ids, query, limit as i64, offset as i64)
                    .await?;
                Ok((
                    hits.into_iter()
                        .map(|h| TextSearchHit {
                            chunk_id: h.chunk_id,
                            book_uuid: h.book_uuid,
                            book_title: h.book_title,
                            file_id: h.file_id,
                            file_uuid: h.file_uuid,
                            chapter_title: h.chapter_title,
                            location: h.location,
                            snippet: h.snippet,
                            fts_rank: Some(h.rank),
                            vec_score: None,
                            fused_score: h.rank,
                        })
                        .collect(),
                    total,
                ))
            }
            TextSearchMode::Semantic => {
                let Some(qv) = query_vec else {
                    return Ok((Vec::new(), 0));
                };
                let total = self.visible_vector_count(collection_ids).await?;
                let scored = self
                    .vector_candidates(collection_ids, qv, offset + limit)
                    .await?;
                let page = scored
                    .into_iter()
                    .skip(offset)
                    .take(limit)
                    .collect::<Vec<_>>();
                let ids: Vec<i64> = page.iter().map(|(id, _)| *id).collect();
                let meta = self.text_hits_for_ids(collection_ids, &ids, None).await?;
                let hits = page
                    .into_iter()
                    .filter_map(|(id, score)| {
                        let (snippet, m) = meta.get(&id)?;
                        Some(TextSearchHit {
                            chunk_id: id,
                            book_uuid: m.book_uuid.clone(),
                            book_title: m.book_title.clone(),
                            file_id: m.file_id,
                            file_uuid: m.file_uuid.clone(),
                            chapter_title: m.chapter_title.clone(),
                            location: m.location.clone(),
                            snippet: snippet.clone(),
                            fts_rank: None,
                            vec_score: Some(score),
                            fused_score: score,
                        })
                    })
                    .collect();
                Ok((hits, total))
            }
            TextSearchMode::Hybrid => {
                let fts = self.fts_candidates(collection_ids, query, RRF_TOP).await?;
                let vecs = match query_vec {
                    Some(qv) => self.vector_candidates(collection_ids, qv, RRF_TOP).await?,
                    None => Vec::new(),
                };
                // RRF fusion over the UNION of both shortlists (no FULL
                // OUTER JOIN: two id lists, one Rust-side merge).
                let mut scores: HashMap<i64, (Option<f64>, Option<f64>, f64)> = HashMap::new();
                for (pos, (id, rank)) in fts.iter().enumerate() {
                    let e = scores.entry(*id).or_insert((None, None, 0.0));
                    e.0 = Some(*rank);
                    e.2 += 1.0 / (RRF_K + (pos as f64 + 1.0));
                }
                for (pos, (id, cos)) in vecs.iter().enumerate() {
                    let e = scores.entry(*id).or_insert((None, None, 0.0));
                    e.1 = Some(*cos);
                    e.2 += 1.0 / (RRF_K + (pos as f64 + 1.0));
                }
                let mut fused: Vec<(i64, f64)> =
                    scores.into_iter().map(|(id, (_, _, s))| (id, s)).collect();
                fused.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(a.0.cmp(&b.0))
                });
                let total = fused.len() as i64;
                let page = fused
                    .into_iter()
                    .skip(offset)
                    .take(limit)
                    .collect::<Vec<_>>();
                let ids: Vec<i64> = page.iter().map(|(id, _)| *id).collect();
                let meta = self
                    .text_hits_for_ids(collection_ids, &ids, Some(query))
                    .await?;
                let fts_map: HashMap<i64, f64> = fts.into_iter().collect();
                let vec_map: HashMap<i64, f64> = vecs.into_iter().collect();
                let hits = page
                    .into_iter()
                    .filter_map(|(id, fused_score)| {
                        let (snippet, m) = meta.get(&id)?;
                        Some(TextSearchHit {
                            chunk_id: id,
                            book_uuid: m.book_uuid.clone(),
                            book_title: m.book_title.clone(),
                            file_id: m.file_id,
                            file_uuid: m.file_uuid.clone(),
                            chapter_title: m.chapter_title.clone(),
                            location: m.location.clone(),
                            snippet: snippet.clone(),
                            fts_rank: fts_map.get(&id).copied(),
                            vec_score: vec_map.get(&id).copied(),
                            fused_score,
                        })
                    })
                    .collect();
                Ok((hits, total))
            }
        }
    }
}

/// Flat metadata passthrough for [`Db::text_hits_for_ids`].
#[derive(Debug, Clone)]
struct TextHitLike {
    book_uuid: String,
    book_title: String,
    file_id: i64,
    file_uuid: String,
    chapter_title: Option<String>,
    location: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct ChunkMetaRow {
    chunk_id: i64,
    book_uuid: String,
    book_title: String,
    file_id: i64,
    file_uuid: String,
    chapter_title: Option<String>,
    location: Option<String>,
    excerpt: String,
}
