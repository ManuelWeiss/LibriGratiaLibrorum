//! FTS search over visible books (totals + hits, post-filter).

use crate::Db;
use crate::db_err;
use crate::sql_fragments::{
    BOOK_AUTHORS_AGG, BOOK_META_JOINS, FIRST_FILE_ADMIN, FIRST_FILE_NONADMIN, MATCHED_ADMIN,
    MATCHED_RANK_ADMIN, MATCHED_RANK_USER, MATCHED_USER,
};
use crate::{FacetCount, SearchFacets, SearchRow, StorageError, fts_escape};

impl Db {
    /// Full-text search over visible books (FTS5, plan section 7): only
    /// books with >=1 accessible `present` file (hidden excluded) match.
    /// `total` and every facet are computed over the whole post-filter
    /// match set, before pagination, so counts never leak inaccessible
    /// books. Facets are capped at 100 values per facet type.
    pub async fn search_visible_books(
        &self,
        user_id: i64,
        is_admin: bool,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<SearchRow>, i64, SearchFacets), StorageError> {
        let Some(fts) = fts_escape(query) else {
            return Ok((Vec::new(), 0, SearchFacets::default()));
        };
        if is_admin {
            let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "{MATCHED_ADMIN}
                 SELECT COUNT(*) FROM matched",
            )))
            .bind(&fts)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<SearchRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "{MATCHED_RANK_ADMIN}
                 SELECT b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        {BOOK_AUTHORS_AGG} AS authors,
                        {FIRST_FILE_ADMIN} AS first_file_rel_path_raw,
                        m.rank, m.snippet
                 FROM matched m
                 JOIN books b ON b.id = m.book_id
                 {BOOK_META_JOINS}
                 ORDER BY m.rank, b.title_sort, b.id LIMIT ? OFFSET ?",
            )))
            .bind(&fts)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            let facets = self.search_facets_admin(&fts).await?;
            Ok((rows, total, facets))
        } else {
            let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "{MATCHED_USER}
                 SELECT COUNT(*) FROM matched",
            )))
            .bind(&fts)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<SearchRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "{MATCHED_RANK_USER}
                 SELECT b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        {BOOK_AUTHORS_AGG} AS authors,
                        {FIRST_FILE_NONADMIN} AS first_file_rel_path_raw,
                        m.rank, m.snippet
                 FROM matched m
                 JOIN books b ON b.id = m.book_id
                 {BOOK_META_JOINS}
                 ORDER BY m.rank, b.title_sort, b.id LIMIT ? OFFSET ?",
            )))
            .bind(&fts)
            .bind(user_id)
            .bind(user_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            let facets = self.search_facets_user(user_id, &fts).await?;
            Ok((rows, total, facets))
        }
    }

    pub(crate) async fn search_facets_admin(
        &self,
        fts: &str,
    ) -> Result<SearchFacets, StorageError> {
        let authors: Vec<FacetCount> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{MATCHED_ADMIN}
             SELECT a.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_authors ba ON ba.book_id = m.book_id
             JOIN authors a ON a.id = ba.author_id
             GROUP BY a.name ORDER BY count DESC, a.name LIMIT 100",
        )))
        .bind(fts)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let series: Vec<FacetCount> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{MATCHED_ADMIN}
             SELECT s.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             JOIN series s ON s.id = b.series_id
             GROUP BY s.name ORDER BY count DESC, s.name LIMIT 100",
        )))
        .bind(fts)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let languages: Vec<FacetCount> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{MATCHED_ADMIN}
             SELECT b.language AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             WHERE b.language IS NOT NULL AND b.language <> ''
             GROUP BY b.language ORDER BY count DESC, b.language LIMIT 100",
        )))
        .bind(fts)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let formats: Vec<FacetCount> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{MATCHED_ADMIN}
             SELECT bf.format AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_files bf ON bf.book_id = m.book_id AND bf.status = 'present'
             GROUP BY bf.format ORDER BY count DESC, bf.format LIMIT 100",
        )))
        .bind(fts)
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
    pub(crate) async fn search_facets_user(
        &self,
        user_id: i64,
        fts: &str,
    ) -> Result<SearchFacets, StorageError> {
        let authors: Vec<FacetCount> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{MATCHED_USER}
             SELECT a.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_authors ba ON ba.book_id = m.book_id
             JOIN authors a ON a.id = ba.author_id
             GROUP BY a.name ORDER BY count DESC, a.name LIMIT 100",
        )))
        .bind(fts)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let series: Vec<FacetCount> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{MATCHED_USER}
             SELECT s.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             JOIN series s ON s.id = b.series_id
             GROUP BY s.name ORDER BY count DESC, s.name LIMIT 100",
        )))
        .bind(fts)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let languages: Vec<FacetCount> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{MATCHED_USER}
             SELECT b.language AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             WHERE b.language IS NOT NULL AND b.language <> ''
             GROUP BY b.language ORDER BY count DESC, b.language LIMIT 100",
        )))
        .bind(fts)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let formats: Vec<FacetCount> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{MATCHED_USER}
             SELECT bf.format AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_files bf ON bf.book_id = m.book_id AND bf.status = 'present'
             JOIN collection_access ca ON ca.collection_id = bf.collection_id
              AND ca.user_id = ? AND ca.level IN ('read', 'write')
             GROUP BY bf.format ORDER BY count DESC, bf.format LIMIT 100",
        )))
        .bind(fts)
        .bind(user_id)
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
}
