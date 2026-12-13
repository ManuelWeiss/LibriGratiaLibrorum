//! Admin user-management DTOs (never carry password hashes).
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Public user shape for admin endpoints. Deliberately omits the
/// password hash: this struct is the only user representation the
/// admin API serializes, so a hash can never leak through it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AdminUserDto {
    pub uuid: String,
    pub username: String,
    pub display_name: Option<String>,
    pub role: String,
    pub disabled: bool,
    pub created: String,
}

/// Create-user request. Bounds mirror the CLI `user_add` exactly:
/// username 1-64 chars, password 12-64 chars (chars, not bytes; see
/// `crates/cli`), display_name at most 128 chars (chars, not bytes).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateUserRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub admin: bool,
}

/// Disable/enable request (PATCH). Exactly one field.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchUserRequest {
    pub disabled: bool,
}

/// Password-reset request. Same 12-64 char bound as creation.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ResetPasswordRequest {
    pub password: String,
}

/// One row of a user's session list (admin only). Deliberately carries
/// ONLY the non-secret identification fields: the 12-char `prefix`
/// (the first chars of the secret, stored for identification, useless
/// as a credential on its own), the client-supplied `user_agent`, and
/// the two expiries. The session `id` column is the SHA-256 hash of
/// the cookie secret and IS the credential at rest — it is never
/// serialized here, and revocation is keyed by `prefix` instead, so
/// this DTO can never leak a usable secret.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AdminSessionDto {
    pub prefix: Option<String>,
    pub user_agent: Option<String>,
    pub expires_at: String,
    pub absolute_expires_at: Option<String>,
}
