//! LibrisGratiaLibris domain core. No I/O: pure types, actor model, errors.
//!
//! Everything depends on `core`; `core` depends on nothing I/O-related.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub mod domain;
pub use domain::{
    Book, BookFile, Collection, CollectionMode, FileFormat, FileStatus, User,
};

/// Stable public identifiers. Internal integer rowids exist in storage but are
/// never exposed over the API; these UUIDs (v7, time-ordered) are the external refs.
pub type PublicId = Uuid;

/// Who / what an operation runs as. See ADR-0001 and the security model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Actor {
    /// An authenticated human user.
    User { user_id: PublicId },
    /// A background job or maintenance task. Scoped per job kind (never a
    /// universal bypass); carries the initiating user where applicable.
    System { job_kind: Option<String> },
    /// A plugin identity. Phase 5 only; no plugin runtime in MVP.
    Plugin { plugin_id: String },
}

/// Execution context threaded through the service layer so every action is
/// attributable and permission-checked. The initiating user is recorded
/// separately from the executing principal; permissions are re-evaluated at
/// job execution time, not just at enqueue time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionContext {
    pub initiated_by: Option<PublicId>,
    pub principal: Actor,
    pub correlation_id: Uuid,
}

impl ExecutionContext {
    pub fn user(user_id: PublicId) -> Self {
        Self {
            initiated_by: Some(user_id),
            principal: Actor::User { user_id },
            correlation_id: Uuid::now_v7(),
        }
    }
    pub fn system(job_kind: impl Into<String>, initiated_by: Option<PublicId>) -> Self {
        Self {
            initiated_by,
            principal: Actor::System {
                job_kind: Some(job_kind.into()),
            },
            correlation_id: Uuid::now_v7(),
        }
    }
}

/// Collection access level granted to a user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessLevel {
    Read,
    Write,
}

/// Domain errors. Infrastructure maps these to problem+json; secrets are never
/// included in error text (see security model).
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("not found")]
    NotFound,
    #[error("forbidden")]
    Forbidden,
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("internal error")]
    Internal,
}

/// Envelope for every versioned JSON payload persisted in `*_json` columns.
/// Each blob carries a schema version so migrations can reject/upgrade safely.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Versioned<T> {
    pub v: u32,
    pub data: T,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn execution_context_records_initiator() {
        let uid = Uuid::now_v7();
        let ctx = ExecutionContext::system("scan_collection", Some(uid));
        assert_eq!(ctx.initiated_by, Some(uid));
    }
    #[test]
    fn versioned_payload_roundtrips() {
        let p = Versioned {
            v: 1,
            data: serde_json::json!({"a": 1}),
        };
        let s = serde_json::to_string(&p).unwrap();
        let back: Versioned<serde_json::Value> = serde_json::from_str(&s).unwrap();
        assert_eq!(back.v, 1);
    }
}
