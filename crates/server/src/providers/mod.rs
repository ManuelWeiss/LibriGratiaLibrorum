//! Metadata providers (plan §12 item 3): suggestions fetched through the
//! [`crate::egress`] guard, never persisted in this slice.

pub(crate) mod openlibrary;

/// Provider names the HTTP layer accepts. This is the extension point for
/// future providers: an unknown `?provider=` answers 422 listing this
/// list (see `provider_candidates`), never 404.
pub(crate) const SUPPORTED_PROVIDERS: &[&str] = &["openlibrary"];

/// One external candidate (suggestion only; the match-and-merge UI that
/// would accept it is a later slice, and nothing here is stored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderCandidate {
    pub(crate) ol_key: String,
    pub(crate) title: String,
    pub(crate) authors: Vec<String>,
    pub(crate) first_publish_year: Option<i64>,
    pub(crate) isbn: Option<String>,
    pub(crate) cover_id: Option<i64>,
}
