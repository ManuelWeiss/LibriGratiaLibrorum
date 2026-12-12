//! Transactional field definitions/values + count helpers.

use crate::Tx;
use crate::exec_fields::{
    count_book_authors_on, count_book_tags_on, ensure_field_definition_on, has_field_value_on,
    identifier_exists_on, insert_field_value_on,
};
use crate::exec_files::list_files_by_collection_on;
use crate::{BookFileRow, StorageError};

impl<'c> Tx<'c> {
    pub async fn list_files_by_collection(
        &mut self,
        collection_id: i64,
    ) -> Result<Vec<BookFileRow>, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        list_files_by_collection_on(conn, collection_id).await
    }
    pub async fn count_book_authors(&mut self, book_id: i64) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        count_book_authors_on(conn, book_id).await
    }
    pub async fn count_book_tags(&mut self, book_id: i64) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        count_book_tags_on(conn, book_id).await
    }
    pub async fn identifier_exists(
        &mut self,
        book_id: i64,
        scheme: &str,
        value: &str,
    ) -> Result<bool, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        identifier_exists_on(conn, book_id, scheme, value).await
    }
    pub async fn ensure_field_definition(
        &mut self,
        key: &str,
        label: &str,
        field_type: &str,
        multi: bool,
        owner: &str,
        config_json: &str,
    ) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        ensure_field_definition_on(conn, key, label, field_type, multi, owner, config_json).await
    }
    pub async fn has_field_value(
        &mut self,
        book_id: i64,
        field_id: i64,
    ) -> Result<bool, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        has_field_value_on(conn, book_id, field_id).await
    }
    pub async fn insert_field_value(
        &mut self,
        book_id: i64,
        field_id: i64,
        value_json: &str,
    ) -> Result<bool, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        insert_field_value_on(conn, book_id, field_id, value_json).await
    }
}
