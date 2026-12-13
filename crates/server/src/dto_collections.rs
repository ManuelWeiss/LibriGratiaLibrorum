//! Collection-creation DTO.
use serde::Deserialize;
use utoipa::ToSchema;

/// Create-collection request. `name` is 1-200 chars after trimming
/// (chars, not bytes; mirrors the shelf bound), `path` must be a
/// non-empty absolute directory path, `mode` is `readonly` or
/// `managed`. Unknown fields are rejected (DTO convention).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateCollectionRequest {
    pub name: String,
    pub path: String,
    pub mode: String,
}
