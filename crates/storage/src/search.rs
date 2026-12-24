//! FTS search over visible books (totals + hits, post-filter).
//!
//! Bind-order rule (Phase 6): `collection_id` is bound ONLY when the
//! query is narrowed (`narrowed == true`), because the narrow clause
//! adds a positional `?` to the CTE. Binding it unconditionally shifts
//! every later bind (LIMIT received the limit value, OFFSET the
//! offset — and in the non-admin rows query LIMIT received the
//! `user_id`), silently returning empty pages while totals stayed
//! correct. sqlx ignores extra *trailing* binds, so count-only queries
//! masked the bug.

use crate::Db;
use crate::db_err;
use crate::sql_fragments::{
    BOOK_META_JOINS, FIRST_FILE_ADMIN, FIRST_FILE_NONADMIN, matched_admin, matched_rank_admin,
    matched_rank_user, matched_user,
};
use crate::{FacetCount, SearchFacets, SearchRow, StorageError, fts_escape};

impl Db {
    /// Full-text search over visible books (FTS5, plan section 7): only
    /// books with >=1 accessible `present` file (hidden excluded) match.
    /// `total` and every facet are computed over the whole post-filter
    /// match set, before pagination, so counts never leak inaccessible
    /// books. Facets are capped at 100 values per facet type.
    /// `collection_id` narrows to books with a present file in that
    /// collection (Phase 6 `?collection=` filter; the caller resolves
    /// the name only among readable collections).
    pub async fn search_visible_books(
        &self,
        user_id: i64,
        is_admin: bool,
        query: &str,
        collection_id: Option<i64>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<SearchRow>, i64, SearchFacets), StorageError> {
        let Some(fts) = fts_escape(query) else {
            return Ok((Vec::new(), 0, SearchFacets::default()));
        };
        let narrowed = collection_id.is_some();
        if is_admin {
            let mut total_q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                "{}SELECT COUNT(*) FROM matched",
                matched_admin(narrowed),
            )))
            .bind(&fts);
            if narrowed {
                total_q = total_q.bind(collection_id);
            }
            let total: i64 = total_q.fetch_one(&self.pool).await.map_err(db_err)?;
            let mut rows_q = sqlx::query_as::<_, SearchRow>(sqlx::AssertSqlSafe(format!(
                "{}SELECT b.id AS book_id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        {FIRST_FILE_ADMIN} AS first_file_rel_path_raw,
                        m.rank, m.snippet
                 FROM matched m
                 JOIN books b ON b.id = m.book_id
                 {BOOK_META_JOINS}
                 ORDER BY m.rank, b.title_sort, b.id LIMIT ? OFFSET ?",
                matched_rank_admin(narrowed),
            )))
            .bind(&fts);
            if narrowed {
                rows_q = rows_q.bind(collection_id);
            }
            let mut rows: Vec<SearchRow> = rows_q
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
            self.attach_authors_search(&mut rows).await?;
            let facets = self
                .search_facets_admin(&fts, narrowed, collection_id)
                .await?;
            Ok((rows, total, facets))
        } else {
            let mut total_q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                "{}SELECT COUNT(*) FROM matched",
                matched_user(narrowed),
            )))
            .bind(&fts)
            .bind(user_id);
            if narrowed {
                total_q = total_q.bind(collection_id);
            }
            let total: i64 = total_q.fetch_one(&self.pool).await.map_err(db_err)?;
            let mut rows_q = sqlx::query_as::<_, SearchRow>(sqlx::AssertSqlSafe(format!(
                "{}SELECT b.id AS book_id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        {FIRST_FILE_NONADMIN} AS first_file_rel_path_raw,
                        m.rank, m.snippet
                 FROM matched m
                 JOIN books b ON b.id = m.book_id
                 {BOOK_META_JOINS}
                 ORDER BY m.rank, b.title_sort, b.id LIMIT ? OFFSET ?",
                matched_rank_user(narrowed),
            )))
            .bind(&fts)
            .bind(user_id);
            if narrowed {
                rows_q = rows_q.bind(collection_id);
            }
            let mut rows: Vec<SearchRow> = rows_q
                .bind(user_id)
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
            self.attach_authors_search(&mut rows).await?;
            let facets = self
                .search_facets_user(user_id, &fts, narrowed, collection_id)
                .await?;
            Ok((rows, total, facets))
        }
    }

    pub(crate) async fn search_facets_admin(
        &self,
        fts: &str,
        narrowed: bool,
        collection_id: Option<i64>,
    ) -> Result<SearchFacets, StorageError> {
        let cte = matched_admin(narrowed);
        let authors = self
            .facet_query(
                &cte,
                fts,
                None,
                narrowed,
                collection_id,
                "SELECT a.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_authors ba ON ba.book_id = m.book_id
             JOIN authors a ON a.id = ba.author_id
             GROUP BY a.name ORDER BY count DESC, a.name LIMIT 100",
            )
            .await?;
        let series = self
            .facet_query(
                &cte,
                fts,
                None,
                narrowed,
                collection_id,
                "SELECT s.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             JOIN series s ON s.id = b.series_id
             GROUP BY s.name ORDER BY count DESC, s.name LIMIT 100",
            )
            .await?;
        let languages = self
            .facet_query(
                &cte,
                fts,
                None,
                narrowed,
                collection_id,
                "SELECT b.language AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             WHERE b.language IS NOT NULL AND b.language <> ''
             GROUP BY b.language ORDER BY count DESC, b.language LIMIT 100",
            )
            .await?;
        let formats = self
            .facet_query(
                &cte,
                fts,
                None,
                narrowed,
                collection_id,
                "SELECT bf.format AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_files bf ON bf.book_id = m.book_id AND bf.status = 'present'
             GROUP BY bf.format ORDER BY count DESC, bf.format LIMIT 100",
            )
            .await?;
        Ok(SearchFacets {
            authors,
            series,
            languages,
            formats,
        })
    }
    pub(crate) async fn search_facets_user(
        &self,
        user_id: i64,
        fts: &str,
        narrowed: bool,
        collection_id: Option<i64>,
    ) -> Result<SearchFacets, StorageError> {
        let cte = matched_user(narrowed);
        let authors = self
            .facet_query(
                &cte,
                fts,
                Some(user_id),
                narrowed,
                collection_id,
                "SELECT a.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_authors ba ON ba.book_id = m.book_id
             JOIN authors a ON a.id = ba.author_id
             GROUP BY a.name ORDER BY count DESC, a.name LIMIT 100",
            )
            .await?;
        let series = self
            .facet_query(
                &cte,
                fts,
                Some(user_id),
                narrowed,
                collection_id,
                "SELECT s.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             JOIN series s ON s.id = b.series_id
             GROUP BY s.name ORDER BY count DESC, s.name LIMIT 100",
            )
            .await?;
        let languages = self
            .facet_query(
                &cte,
                fts,
                Some(user_id),
                narrowed,
                collection_id,
                "SELECT b.language AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             WHERE b.language IS NOT NULL AND b.language <> ''
             GROUP BY b.language ORDER BY count DESC, b.language LIMIT 100",
            )
            .await?;
        // The formats facet re-checks readability per file (the
        // matched CTE only proves the book is visible through SOME
        // readable file, so format counts join readable files only).
        // Its extra `?` (the collection_access user) comes after the
        // CTE binds, hence the separate body below.
        let formats_q = sqlx::AssertSqlSafe(format!(
            "{}SELECT bf.format AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_files bf ON bf.book_id = m.book_id AND bf.status = 'present'
             JOIN collection_access ca ON ca.collection_id = bf.collection_id
              AND ca.user_id = ? AND ca.level IN ('read', 'write')
             GROUP BY bf.format ORDER BY count DESC, bf.format LIMIT 100",
            cte,
        ));
        let mut formats_q = sqlx::query_as::<_, FacetCount>(formats_q)
            .bind(fts)
            .bind(user_id);
        if narrowed {
            formats_q = formats_q.bind(collection_id);
        }
        let formats: Vec<FacetCount> = formats_q
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(SearchFacets {
            authors,
            series,
            languages,
            formats,
        })
    }

    /// One post-filter facet aggregate over the matched CTE. Bind
    /// order: `fts`, then the visibility `user_id` (non-admin only),
    /// then the collection id (only when narrowed — same rule as the
    /// rows/total queries above).
    async fn facet_query(
        &self,
        cte: &str,
        fts: &str,
        user_id: Option<i64>,
        narrowed: bool,
        collection_id: Option<i64>,
        body: &str,
    ) -> Result<Vec<FacetCount>, StorageError> {
        let mut q =
            sqlx::query_as::<_, FacetCount>(sqlx::AssertSqlSafe(format!("{cte}{body}"))).bind(fts);
        if let Some(uid) = user_id {
            q = q.bind(uid);
        }
        if narrowed {
            q = q.bind(collection_id);
        }
        q.fetch_all(&self.pool).await.map_err(db_err)
    }
}
