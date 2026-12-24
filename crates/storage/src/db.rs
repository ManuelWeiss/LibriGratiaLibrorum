//! `Db` pool wrapper: open (migrate + FK check), read-only open, checkpoint, integrity.

use crate::db_err;
use crate::{StorageError, new_uuid};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
use std::path::Path;
use std::time::Duration;

/// Fail closed: no silent FK-less operation.
async fn assert_foreign_keys(pool: &SqlitePool) -> Result<(), StorageError> {
    let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
    if fk != 1 {
        return Err(StorageError::Db(
            "foreign_keys pragma not enforced".to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Db {
    pub(crate) pool: SqlitePool,
}

impl Db {
    pub async fn open(path: &Path) -> Result<Self, StorageError> {
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePool::connect_with(opts).await.map_err(db_err)?;
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .map_err(|e| StorageError::Db(e.to_string()))?;
        // Fail closed: no silent FK-less operation.
        assert_foreign_keys(&pool).await?;
        // Backfill shelf uuids predating migration 0004 (v7 uuids cannot
        // be minted in SQL). Idempotent: only NULL rows are touched.
        let unuuided: Vec<i64> = sqlx::query_scalar("SELECT id FROM shelves WHERE uuid IS NULL")
            .fetch_all(&pool)
            .await
            .map_err(db_err)?;
        for id in unuuided {
            sqlx::query("UPDATE shelves SET uuid = ? WHERE id = ?")
                .bind(new_uuid())
                .bind(id)
                .execute(&pool)
                .await
                .map_err(db_err)?;
        }
        // Backfill authors.sort with the surname-aware key (migration
        // 0011 handles the two-token plain case in SQL; this Rust pass
        // is the exact, idempotent authority for every row: it rewrites
        // only rows whose stored sort differs from
        // `author_sort_key(name)`, so inverted names and already-correct
        // rows are untouched, and re-runs are no-ops).
        let authors: Vec<(i64, String, String)> =
            sqlx::query_as("SELECT id, name, sort FROM authors")
                .fetch_all(&pool)
                .await
                .map_err(db_err)?;
        for (id, name, sort) in authors {
            let key = crate::exec::author_sort_key(&name);
            if key != sort {
                sqlx::query("UPDATE authors SET sort = ? WHERE id = ?")
                    .bind(&key)
                    .bind(id)
                    .execute(&pool)
                    .await
                    .map_err(db_err)?;
            }
        }
        Ok(Self { pool })
    }
    /// Open an existing database read-only (readiness probes).
    ///
    /// Never creates the file and never runs migrations. Fails when the
    /// file is missing instead of creating it.
    pub async fn open_read_only(path: &Path) -> Result<Self, StorageError> {
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false)
            .read_only(true)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePool::connect_with(opts).await.map_err(db_err)?;
        // Fail closed: no silent FK-less operation.
        assert_foreign_keys(&pool).await?;
        Ok(Self { pool })
    }
    pub async fn checkpoint(&self) -> Result<(), StorageError> {
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
    pub async fn integrity_check(&self) -> Result<String, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as("PRAGMA integrity_check")
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(rows.into_iter().map(|(s,)| s).collect::<Vec<_>>().join(";"))
    }
}
