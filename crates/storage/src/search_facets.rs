//! Search facet counts (authors/series/languages/formats) over the post-filter match set.

use crate::Db;
use crate::db_err;
use crate::sql_fragments::{MATCHED_ADMIN, MATCHED_USER};
use crate::{FacetCount, SearchFacets, StorageError};

impl Db {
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
