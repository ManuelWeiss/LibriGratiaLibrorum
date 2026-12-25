//! Collection-creation DTO.
use serde::Deserialize;
use utoipa::ToSchema;

/// Create-collection request. `name` is 1-200 chars after trimming
/// (chars, not bytes; mirrors the shelf bound), `mode` is `readonly`
/// or `managed`. `backend` defaults to `local` when omitted (every
/// existing payload is therefore unchanged): `local` requires a
/// non-empty absolute `path`; `s3` requires `s3_bucket` +
/// `s3_prefix` (`s3_region`/`s3_endpoint` optional, inheriting
/// `[s3]` config) and rejects a non-empty `path`. Unknown fields are
/// rejected (DTO convention).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateCollectionRequest {
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
    pub mode: String,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub s3_bucket: Option<String>,
    #[serde(default)]
    pub s3_prefix: Option<String>,
    #[serde(default)]
    pub s3_region: Option<String>,
    #[serde(default)]
    pub s3_endpoint: Option<String>,
}
