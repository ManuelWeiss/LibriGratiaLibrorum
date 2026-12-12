//! Collection sharing: grants, revokes, membership listing.

use crate::Db;
use crate::db_err;
use crate::{MemberRow, StorageError};

impl Db {
    pub async fn grant_access(
        &self,
        collection_id: i64,
        user_id: i64,
        level: &str,
        granted_by: Option<&str>,
    ) -> Result<(), StorageError> {
        if level != "read" && level != "write" {
            return Err(StorageError::InvalidInput(format!("bad level {level}")));
        }
        sqlx::query(
            "INSERT INTO collection_access (collection_id, user_id, level, granted_by)
             VALUES (?, ?, ?, ?)
             ON CONFLICT (collection_id, user_id)
             DO UPDATE SET level = excluded.level, granted_by = excluded.granted_by, granted_at = datetime('now')",
        )
        .bind(collection_id)
        .bind(user_id)
        .bind(level)
        .bind(granted_by)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }
    pub async fn revoke_access(
        &self,
        collection_id: i64,
        user_id: i64,
    ) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM collection_access WHERE collection_id = ? AND user_id = ?")
            .bind(collection_id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
    pub async fn list_members(&self, collection_id: i64) -> Result<Vec<MemberRow>, StorageError> {
        sqlx::query_as::<_, MemberRow>(
            "SELECT ca.user_id, u.username, ca.level, ca.granted_at
             FROM collection_access ca JOIN users u ON u.id = ca.user_id
             WHERE ca.collection_id = ?
             ORDER BY u.username",
        )
        .bind(collection_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
    pub async fn get_access(
        &self,
        collection_id: i64,
        user_id: i64,
    ) -> Result<Option<String>, StorageError> {
        sqlx::query_scalar::<_, String>(
            "SELECT level FROM collection_access WHERE collection_id = ? AND user_id = ?",
        )
        .bind(collection_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)
    }
}
