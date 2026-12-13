//! Auth DTOs (login / current user / collections).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CurrentUser {
    pub username: String,
    pub role: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CollectionDto {
    pub uuid: String,
    pub name: String,
    pub mode: String,
    pub level: String,
    pub book_count: i64,
    /// Caller is the collection owner or an admin (may unregister it).
    pub owner: bool,
}
