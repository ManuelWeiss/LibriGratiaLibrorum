//! Merge-suggestion DTOs (list / accept / refresh).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::dto_books::AuthorRef;

/// One visible member book of a suggestion. `file_name` follows the
/// library-wide rule (basename of the first present file the caller
/// may read, else `null`) — same shape as `BookDto`'s display fields,
/// so the UI renders every book identically.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SuggestionBookDto {
    pub book_uuid: String,
    pub title: String,
    pub authors: Vec<AuthorRef>,
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
}

/// One suggestion group. `reason` is `identifier` (score 1.0) or
/// `title_author` (score 0.9); `detail` names the matched key in
/// human-readable form. `books` carries ONLY books the caller may see
/// (the list is strictly visible: a group with any invisible member
/// is never returned, so `books.len()` is the whole group).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SuggestionDto {
    pub id: i64,
    pub reason: String,
    pub score: f64,
    pub detail: String,
    pub created_at: String,
    pub books: Vec<SuggestionBookDto>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SuggestionsResponse {
    pub items: Vec<SuggestionDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

/// Accept a suggestion by merging a member subset. Both fields are
/// optional: an absent/empty `book_uuids` means "all members in
/// listed order"; an absent `into` means the first listed book is the
/// survivor (same default as `POST /api/v1/books/merge`). A given
/// `book_uuids` must be a subset of the suggestion's members (else
/// 400, generic) so accept can never merge outside the suggestion.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"book_uuids": ["00000000-0000-7000-8000-000000000001", "00000000-0000-7000-8000-000000000002"], "into": "00000000-0000-7000-8000-000000000001"}))]
pub struct AcceptSuggestionRequest {
    #[serde(default)]
    pub book_uuids: Option<Vec<String>>,
    #[serde(default)]
    pub into: Option<String>,
}

/// Suggestion-refresh enqueue confirmation (`suggest_merges` job).
/// Re-enqueueing a pending generation returns the SAME job (storage
/// `ON CONFLICT DO NOTHING` + select-by-key), never a duplicate —
/// same idempotency contract as the scan enqueue.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SuggestionRefreshResponse {
    pub id: i64,
    pub state: String,
}
