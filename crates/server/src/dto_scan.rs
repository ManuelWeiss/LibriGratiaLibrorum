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
