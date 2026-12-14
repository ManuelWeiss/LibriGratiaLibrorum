//! Users, sessions, and API tokens (hash/prefix at rest).

use crate::Db;
use crate::db_err;
use crate::{SessionRow, StorageError, TokenRow, UserRow, new_uuid};

impl Db {
    pub async fn create_user(
        &self,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
        role: &str,
    ) -> Result<UserRow, StorageError> {
        if role != "admin" && role != "user" {
            return Err(StorageError::InvalidInput(format!("bad role {role}")));
        }
        let uuid = new_uuid();
        sqlx::query(
            "INSERT INTO users (uuid, username, display_name, password_hash, role)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(username)
        .bind(display_name)
        .bind(password_hash)
        .bind(role)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        self.get_user_by_name(username).await
    }
    pub async fn get_user_by_name(&self, username: &str) -> Result<UserRow, StorageError> {
        sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE username = ?")
            .bind(username)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("user {username}")))
    }
    pub async fn get_user(&self, id: i64) -> Result<UserRow, StorageError> {
        sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("user id {id}")))
    }
    pub async fn set_password_hash(&self, id: i64, hash: &str) -> Result<(), StorageError> {
        sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
            .bind(hash)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        self.delete_user_sessions(id).await
    }
    pub async fn disable_user(&self, id: i64, disabled: bool) -> Result<(), StorageError> {
        sqlx::query("UPDATE users SET disabled = ? WHERE id = ?")
            .bind(disabled)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        if disabled {
            self.delete_user_sessions(id).await?;
        }
        Ok(())
    }
    pub async fn list_users(&self) -> Result<Vec<UserRow>, StorageError> {
        sqlx::query_as::<_, UserRow>("SELECT * FROM users ORDER BY username")
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }
    pub async fn create_session(
        &self,
        id_hash: &str,
        prefix: &str,
        user_id: i64,
        expires_at: &str,
        absolute_expires_at: &str,
        user_agent: Option<&str>,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT INTO sessions (id, prefix, user_id, expires_at, absolute_expires_at, user_agent)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id_hash)
        .bind(prefix)
        .bind(user_id)
        .bind(expires_at)
        .bind(absolute_expires_at)
        .bind(user_agent)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }
    pub async fn get_session(&self, id_hash: &str) -> Result<Option<SessionRow>, StorageError> {
        sqlx::query_as::<_, SessionRow>(
            "SELECT * FROM sessions
             WHERE id = ? AND expires_at > datetime('now')
               AND absolute_expires_at IS NOT NULL
               AND absolute_expires_at > datetime('now')",
        )
        .bind(id_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)
    }
    pub async fn touch_session(&self, id_hash: &str, expires_at: &str) -> Result<(), StorageError> {
        sqlx::query("UPDATE sessions SET expires_at = ? WHERE id = ?")
            .bind(expires_at)
            .bind(id_hash)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
    pub async fn delete_session(&self, id_hash: &str) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(id_hash)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
    pub async fn delete_user_sessions(&self, user_id: i64) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM sessions WHERE user_id = ?")
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
    pub async fn list_user_sessions(&self, user_id: i64) -> Result<Vec<SessionRow>, StorageError> {
        sqlx::query_as::<_, SessionRow>(
            "SELECT * FROM sessions WHERE user_id = ? ORDER BY expires_at DESC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
    pub async fn create_token(
        &self,
        user_id: i64,
        name: &str,
        prefix: &str,
        token_hash: &str,
        scopes: &str,
        expires_at: Option<&str>,
    ) -> Result<TokenRow, StorageError> {
        sqlx::query(
            "INSERT INTO api_tokens (user_id, name, prefix, token_hash, scopes, expires_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(user_id)
        .bind(name)
        .bind(prefix)
        .bind(token_hash)
        .bind(scopes)
        .bind(expires_at)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        // Read back without the expiry filter `get_token_by_prefix`
        // applies: inserting an already-expired token must still
        // return its row (authentication filters expiry separately).
        sqlx::query_as::<_, TokenRow>("SELECT * FROM api_tokens WHERE prefix = ?")
            .bind(prefix)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::Corrupt("token vanished after insert".to_string()))
    }
    pub async fn get_token_by_prefix(
        &self,
        prefix: &str,
    ) -> Result<Option<TokenRow>, StorageError> {
        sqlx::query_as::<_, TokenRow>(
            "SELECT * FROM api_tokens WHERE prefix = ? AND (expires_at IS NULL OR expires_at > datetime('now'))",
        )
        .bind(prefix)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)
    }
    pub async fn touch_token(&self, id: i64) -> Result<(), StorageError> {
        sqlx::query("UPDATE api_tokens SET last_used_at = datetime('now') WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
    pub async fn revoke_token(&self, id: i64) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM api_tokens WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
    pub async fn list_user_tokens(&self, user_id: i64) -> Result<Vec<TokenRow>, StorageError> {
        sqlx::query_as::<_, TokenRow>("SELECT * FROM api_tokens WHERE user_id = ? ORDER BY id")
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }
    /// Revoke one token owned by `user_id`. Returns `true` when a row
    /// was actually deleted, `false` for another user's or a
    /// nonexistent id (both answered 404 by the caller).
    pub async fn revoke_user_token(&self, user_id: i64, id: i64) -> Result<bool, StorageError> {
        let res = sqlx::query("DELETE FROM api_tokens WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(res.rows_affected() > 0)
    }
    /// Rotate one owned token atomically: the old row is deleted and a
    /// new row (same name, scopes forced to `["read"]`, the old expiry
    /// carried over verbatim) is inserted in one transaction, so there
    /// is no window in which both secrets are valid and no window in
    /// which the caller has none. `None` means the id is not this
    /// user's (or does not exist): nothing is written. The scopes are
    /// deliberately not carried from the old row: these HTTP tokens
    /// are read-only OPDS credentials, so rotation can only ever
    /// narrow a CLI-minted write token to read, never widen anything.
    pub async fn rotate_user_token(
        &self,
        user_id: i64,
        id: i64,
        prefix: &str,
        token_hash: &str,
    ) -> Result<Option<TokenRow>, StorageError> {
        let mut tx = self.transaction().await?;
        let old: Option<TokenRow> =
            sqlx::query_as::<_, TokenRow>("SELECT * FROM api_tokens WHERE id = ? AND user_id = ?")
                .bind(id)
                .bind(user_id)
                .fetch_optional(&mut *tx.tx)
                .await
                .map_err(db_err)?;
        let Some(old) = old else {
            return Ok(None);
        };
        sqlx::query(
            "INSERT INTO api_tokens (user_id, name, prefix, token_hash, scopes, expires_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(user_id)
        .bind(&old.name)
        .bind(prefix)
        .bind(token_hash)
        .bind(r#"["read"]"#)
        .bind(old.expires_at.as_deref())
        .execute(&mut *tx.tx)
        .await
        .map_err(db_err)?;
        sqlx::query("DELETE FROM api_tokens WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(user_id)
            .execute(&mut *tx.tx)
            .await
            .map_err(db_err)?;
        let row: Option<TokenRow> =
            sqlx::query_as::<_, TokenRow>("SELECT * FROM api_tokens WHERE prefix = ?")
                .bind(prefix)
                .fetch_optional(&mut *tx.tx)
                .await
                .map_err(db_err)?;
        tx.commit().await?;
        Ok(row)
    }
}
