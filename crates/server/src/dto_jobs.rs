//! Job-visibility DTOs (admin sees all, non-admin only own).
//!
//! Payload-exposure decision: `JobRow.payload_json` is **never**
//! serialized. The only production payload today is the scan payload
//! `{"collection": "<name>", "deep": <bool>}` (no filesystem paths), but
//! `payload_json` is unconstrained TEXT and a future kind could embed
//! server paths, so the stricter choice is to expose a parsed `summary`
//! (the collection name for scan jobs, `None` for undecodable/other
//! kinds) and nothing else. `idempotency_key` is likewise omitted (it
//! restates the kind + target `summary` already carries).
//! `initiator_user_id` is exposed as the raw id only (no username join):
//! the schema stays flat, and the id is whatever the caller is already
//! authorized to see (admins see all, non-admins only their own).
use serde::Serialize;
use utoipa::ToSchema;

/// One job row as the jobs API serializes it. Mirrors `JobRow`
/// minus `payload_json`/`idempotency_key` (see module docs).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct JobDto {
    pub id: i64,
    pub kind: String,
    pub state: String,
    pub attempts: i64,
    pub max_attempts: i64,
    pub error: Option<String>,
    pub run_after: String,
    pub lease_until: Option<String>,
    pub worker_claim: Option<String>,
    pub created: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// The user id of the HTTP caller who enqueued the job, or null
    /// for CLI/system jobs (admin-only rows).
    pub initiator_user_id: Option<i64>,
    /// Parsed payload summary: the collection name for
    /// `scan_collection` jobs, `None` otherwise.
    pub summary: Option<String>,
}
