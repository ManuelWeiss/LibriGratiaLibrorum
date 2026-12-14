//! Reader configuration DTO (`GET /api/v1/reader-config`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Reader delivery mode. `isolated` means the configured separate
/// reader origin (`reader_base_url`, no app cookies) serves the
/// reader; `dev-fallback` is the warned same-origin degraded mode
/// (plan §12 item 1), never the shipped default.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReaderMode {
    Isolated,
    DevFallback,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ReaderConfigDto {
    /// Isolated reader base URL (trailing slash stripped), or `null`
    /// when unset (dev fallback). Contains no secrets: it is an
    /// operator-configured origin, not a credential.
    #[schema(example = "https://reader.example.com")]
    pub reader_base_url: Option<String>,
    #[schema(example = "dev-fallback")]
    pub mode: ReaderMode,
}
