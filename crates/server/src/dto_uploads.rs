//! Managed-upload DTOs.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Result of `POST /api/v1/uploads` (201).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UploadResponse {
    pub book_uuid: String,
    pub file_id: i64,
    pub deduplicated: bool,
}
