//! Scan-trigger DTO (inline collection rescan).

use serde::Serialize;
use utoipa::ToSchema;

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
