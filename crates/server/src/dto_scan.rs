//! Scan-trigger DTOs (inline collection rescan + enqueue mode).
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Result of one inline scan (mirrors the `ScanReport` counts).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ScanResponse {
    pub added: usize,
    pub updated: usize,
    pub moved: usize,
    pub restored: usize,
    pub missing: usize,
    pub generation: i64,
    pub outcome: String,
}

/// Query for `POST /api/v1/collections/{name}/scan`.
///
/// `mode` is `inline` (default, the pre-existing blocking 200 +
/// counts behavior) or `enqueue` (202 + this response, work runs
/// on the server background worker). Any other value is the
/// uniform 400 `invalid_input`.
#[derive(Debug, Clone, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct ScanQuery {
    pub mode: Option<String>,
}

/// Enqueued scan: the job id to poll (`GET /api/v1/admin/jobs/{id}`)
/// and its current state. Answered with 202 whether the job was
/// newly enqueued or an existing pending job was returned via the
/// idempotency key (no duplicate is ever created); the only way
/// to tell the two apart is the id (and `state`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ScanEnqueueResponse {
    pub id: i64,
    pub state: String,
}

/// One collection's scan-lock state for the admin Scans view.
/// `locked_until` is the raw stored string (or null); `lock_held`
/// applies the storage held rule (`locked_until IS NOT NULL AND
/// locked_until >= datetime('now')`), so an expired lease reads as
/// idle. Collections with no `scanner_state` row read as
/// `generation: 0`, `locked_until: null`, `lock_held: false`,
/// `last_outcome: null`, `updated_at: null`. No paths or secrets —
/// `locked_until`/`last_outcome` are safe operational data.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ScanLockDto {
    pub collection: String,
    pub generation: i64,
    pub locked_until: Option<String>,
    pub lock_held: bool,
    pub last_outcome: Option<String>,
    pub updated_at: Option<String>,
}

/// Force-release result: `released` is whether a lock was actually
/// held at release time (idempotent — a second release answers
/// `released: false`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ScanLockReleaseResponse {
    pub collection: String,
    pub released: bool,
}
