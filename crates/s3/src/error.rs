//! Error type for [`crate::ObjectStore`] operations. No variant
//! ever carries credentials, request payloads, or raw SDK error
//! text: the mapping keeps only the S3 error code (and HTTP status
//! as fallback), so a hostile endpoint that echoes request data
//! cannot inject secrets through error strings. `NotFound` /
//! `Forbidden` / `Transient` / `Permanent` carry no message;
//! `Transient` / `Permanent` / `Other` hold only the code /
//! operation tokens.

use thiserror::Error;

/// Failures from [`crate::ObjectStore`] operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ObjectStoreError {
    /// The bucket or key does not exist (never a separate "exists"
    /// signal: invisible and nonexistent are the same by design).
    #[error("object not found")]
    NotFound,
    /// The credentials may not access this resource.
    #[error("forbidden")]
    Forbidden,
    /// Retryable failure (transport, timeout, throttling, 5xx).
    /// The string is a sanitized `"<op>: <code-or-status>"` token.
    #[error("transient object-store error: {0}")]
    Transient(String),
    /// The request as stated will never succeed (client error: bad
    /// range, malformed request, ...). Retrying without changing it
    /// is pointless. Sanitized token, same shape as `Transient`.
    #[error("permanent object-store error: {0}")]
    Permanent(String),
    /// A conditional `put_if_absent` lost its race: the key already
    /// exists (HTTP 412 `PreconditionFailed`). This is a protocol
    /// outcome, not a transport failure — the caller re-stats and
    /// hash-compares like the head-then-put fallback. Carries no
    /// message (like `NotFound`): the key/bucket never reach logs.
    #[error("object already exists (precondition failed)")]
    PreconditionFailed,
    /// Unclassified failure (SDK construction / unparseable response).
    /// Sanitized token, same shape as `Transient`.
    #[error("object-store error: {0}")]
    Other(String),
}

impl ObjectStoreError {
    /// Retryable? Only `Transient`: callers may retry those and must
    /// not retry `NotFound` / `Forbidden` / `Permanent` / `Other`.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Transient(_))
    }
}
