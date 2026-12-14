//! Self-service OPDS-token DTOs (`/api/v1/auth/tokens`).
//!
//! These tokens are read-only (`["read"]` scopes, always): they are
//! the OPDS-reader credential (Bearer against `/opds`, the feeds and
//! the download/cover links), never a general API write credential.
//! `TokenDto` (list) deliberately carries no secret material — the
//! one-time presented secret (`TokenCreatedDto::token`) appears only
//! in the 201 response body of create/regenerate, and neither the
//! stored hash nor an old secret is ever serialized. Write-scoped
//! tokens stay CLI-managed (`lgl token`), unchanged.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Issue-body for a new OPDS token. There is deliberately **no**
/// `scopes` field: HTTP-issued tokens are always read-only, and
/// `deny_unknown_fields` makes a caller asking for `write` fail 400
/// instead of silently receiving a narrower token than asked for.
/// `expires_days` is optional (absent = never expires); when present
/// it must be 1..=365.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"name": "kobo-reader", "expires_days": 30}))]
pub struct CreateTokenRequest {
    pub name: String,
    #[serde(default)]
    pub expires_days: Option<i64>,
}

/// One of the caller's tokens (list form). `prefix` is the token's
/// 12-char public identifier; `scopes` are the stored scope names.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TokenDto {
    #[schema(example = 1)]
    pub id: i64,
    #[schema(example = "kobo-reader")]
    pub name: String,
    #[schema(example = "a1b2c3d4e5f6")]
    pub prefix: Option<String>,
    #[schema(example = json!(["read"]))]
    pub scopes: Vec<String>,
    #[schema(example = "2027-01-13 00:00:00")]
    pub expires_at: Option<String>,
    #[schema(example = "2026-12-14 00:00:00")]
    pub last_used_at: Option<String>,
}

/// The 201 body for create/regenerate: the list form plus `token`,
/// the presented `lgl_...` secret. Shown once — the server stores
/// only prefix + SHA-256 hash, and no later response contains it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TokenCreatedDto {
    #[schema(example = 1)]
    pub id: i64,
    #[schema(example = "kobo-reader")]
    pub name: String,
    #[schema(example = "a1b2c3d4e5f6")]
    pub prefix: Option<String>,
    #[schema(example = json!(["read"]))]
    pub scopes: Vec<String>,
    #[schema(example = "2027-01-13 00:00:00")]
    pub expires_at: Option<String>,
    #[schema(example = "2026-12-14 00:00:00")]
    pub last_used_at: Option<String>,
    #[schema(example = "lgl_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")]
    pub token: String,
}
