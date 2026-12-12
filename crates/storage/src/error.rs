//! Storage errors and shared helpers.

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Db(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("corrupt row: {0}")]
    Corrupt(String),
}

pub(crate) fn db_err(e: sqlx::Error) -> StorageError {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            StorageError::Conflict(d.message().to_string())
        }
        sqlx::Error::RowNotFound => StorageError::NotFound(e.to_string()),
        _ => StorageError::Db(e.to_string()),
    }
}

pub fn new_uuid() -> String {
    uuid::Uuid::now_v7().to_string()
}
