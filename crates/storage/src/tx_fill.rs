//! Transactional fill-if-empty (Calibre enrichment targets) + field values.

use crate::StorageError;
use crate::Tx;
use crate::db_err;

impl<'c> Tx<'c> {
    pub async fn fill_title_if_empty(
        &mut self,
        book_id: i64,
        title: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET title = ?, updated_at = datetime('now')
             WHERE id = ? AND TRIM(title) = ''",
        )
        .bind(title)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_title_sort_if_empty(
        &mut self,
        book_id: i64,
        title_sort: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET title_sort = ?, updated_at = datetime('now')
             WHERE id = ? AND TRIM(title_sort) = ''",
        )
        .bind(title_sort)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_language_if_empty(
        &mut self,
        book_id: i64,
        value: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET language = ?, updated_at = datetime('now')
             WHERE id = ? AND (language IS NULL OR TRIM(language) = '')",
        )
        .bind(value)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_pubdate_if_empty(
        &mut self,
        book_id: i64,
        value: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET pubdate = ?, updated_at = datetime('now')
             WHERE id = ? AND (pubdate IS NULL OR TRIM(pubdate) = '')",
        )
        .bind(value)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_description_if_empty(
        &mut self,
        book_id: i64,
        value: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET description = ?, updated_at = datetime('now')
             WHERE id = ? AND (description IS NULL OR TRIM(description) = '')",
        )
        .bind(value)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_series_if_empty(
        &mut self,
        book_id: i64,
        series_name: &str,
    ) -> Result<bool, StorageError> {
        let current =
            sqlx::query_scalar::<_, Option<i64>>("SELECT series_id FROM books WHERE id = ?")
                .bind(book_id)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?
                .flatten();
        if current.is_some() {
            return Ok(false);
        }
        let series_id = self.ensure_series(series_name).await?;
        let r = sqlx::query(
            "UPDATE books SET series_id = ?, updated_at = datetime('now')
             WHERE id = ? AND series_id IS NULL",
        )
        .bind(series_id)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_series_index_if_empty(
        &mut self,
        book_id: i64,
        index: f64,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET series_index = ?, updated_at = datetime('now')
             WHERE id = ? AND series_index IS NULL",
        )
        .bind(index)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_publisher_if_empty(
        &mut self,
        book_id: i64,
        publisher_name: &str,
    ) -> Result<bool, StorageError> {
        let current =
            sqlx::query_scalar::<_, Option<i64>>("SELECT publisher_id FROM books WHERE id = ?")
                .bind(book_id)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?
                .flatten();
        if current.is_some() {
            return Ok(false);
        }
        let publisher_id = self.ensure_publisher(publisher_name).await?;
        let r = sqlx::query(
            "UPDATE books SET publisher_id = ?, updated_at = datetime('now')
             WHERE id = ? AND publisher_id IS NULL",
        )
        .bind(publisher_id)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_source_rating_if_null(
        &mut self,
        book_id: i64,
        rating: i64,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET source_rating = ?, updated_at = datetime('now')
             WHERE id = ? AND source_rating IS NULL",
        )
        .bind(rating)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
}
