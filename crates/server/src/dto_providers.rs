//! Provider-candidate DTOs (HTTP wire shape for provider suggestions).

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// One provider suggestion (candidates only; nothing is stored).
/// `cover_id` is the provider's cover identifier (URL only in this
/// slice — no cover bytes are fetched).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProviderCandidateDto {
    pub ol_key: String,
    pub title: String,
    pub authors: Vec<String>,
    pub first_publish_year: Option<i64>,
    pub isbn: Option<String>,
    pub cover_id: Option<i64>,
}

/// Envelope for the candidate list (envelope, not a bare array, so a
/// future provider can add envelope metadata without breaking the
/// `candidates` clients already read).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProviderCandidatesResponse {
    pub candidates: Vec<ProviderCandidateDto>,
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct ProviderCandidatesQuery {
    /// Which metadata provider to query (`openlibrary` in this slice;
    /// absent means `openlibrary`).
    pub provider: Option<String>,
}
