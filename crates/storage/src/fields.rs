//! Extension fields: definitions, values, counts.

use crate::Db;
use crate::db_err;
use crate::exec_fields::{
    count_book_authors_on, count_book_tags_on, ensure_field_definition_on, has_field_value_on,
    identifier_exists_on, insert_field_value_on,
};
use crate::{FieldValueRow, StorageError};

impl Db {
    pub async fn count_book_authors(&self, book_id: i64) -> Result<i64, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        count_book_authors_on(&mut conn, book_id).await
    }
    pub async fn count_book_tags(&self, book_id: i64) -> Result<i64, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        count_book_tags_on(&mut conn, book_id).await
    }
    pub async fn identifier_exists(
        &self,
        book_id: i64,
        scheme: &str,
        value: &str,
    ) -> Result<bool, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        identifier_exists_on(&mut conn, book_id, scheme, value).await
    }
    pub async fn ensure_field_definition(
        &self,
        key: &str,
        label: &str,
        field_type: &str,
        multi: bool,
        owner: &str,
        config_json: &str,
    ) -> Result<i64, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        ensure_field_definition_on(&mut conn, key, label, field_type, multi, owner, config_json)
            .await
    }
    pub async fn has_field_value(&self, book_id: i64, field_id: i64) -> Result<bool, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        has_field_value_on(&mut conn, book_id, field_id).await
    }
    pub async fn insert_field_value(
        &self,
        book_id: i64,
        field_id: i64,
        value_json: &str,
    ) -> Result<bool, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        insert_field_value_on(&mut conn, book_id, field_id, value_json).await
    }
    pub async fn list_field_values(
        &self,
        book_id: i64,
    ) -> Result<Vec<FieldValueRow>, StorageError> {
        sqlx::query_as::<_, FieldValueRow>(
            "SELECT fv.book_id, fv.field_id, fv.value_json, fd.key AS field_key
             FROM field_values fv
             JOIN field_definitions fd ON fd.id = fv.field_id
             WHERE fv.book_id = ?
             ORDER BY fd.key, fv.value_json",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
}
