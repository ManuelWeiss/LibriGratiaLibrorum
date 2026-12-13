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
