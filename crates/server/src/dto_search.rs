//! Search / missing / duplicate DTOs.

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::dto_books::book_core_struct;

#[derive(Debug, Clone, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    /// Limit the search to one collection by NAME (Phase 6; same
    /// resolution rule as `?collection=` on `/books`).
    pub collection: Option<String>,
}

book_core_struct!(SearchHitDto, {
    /// Display fallback, same rule as [`crate::dto_books::BookDto::file_name`]: basename
    /// (never a path) of the first `present` file the caller may read,
    /// or `null` when none is readable.
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
    pub rank: f64,
    pub snippet: String,
    /// The caller's per-user rating (`user_book_state.rating`,
    /// 0..=10; never the global `source_rating`).
    #[schema(example = 8)]
    pub user_rating: Option<i64>,
    /// The caller's reading percent (0..=100; `null` = not started).
    #[schema(example = 42.5)]
    pub progress_percent: Option<f64>,
    /// Server time of the caller's last progress/rating write
    /// (ISO-8601 UTC); `null` when never written.
    #[schema(example = "2026-12-14 00:00:00")]
    pub progress_updated_at: Option<String>,
});

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct FacetCountDto {
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SearchFacetsDto {
    pub authors: Vec<FacetCountDto>,
    pub series: Vec<FacetCountDto>,
    pub languages: Vec<FacetCountDto>,
    pub formats: Vec<FacetCountDto>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SearchResponse {
    pub items: Vec<SearchHitDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
    /// Aggregates over the whole post-filter match set (before
    /// pagination), capped at 100 values per facet type. Never computed
    /// over inaccessible books.
    pub facets: SearchFacetsDto,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MissingItemDto {
    pub book_uuid: String,
    pub title: String,
    pub file_id: i64,
    /// Stored file name only (never a server path).
    pub filename: String,
    pub missing_since: Option<String>,
    pub collection_uuid: String,
    pub collection_name: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MissingResponse {
    pub items: Vec<MissingItemDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DuplicateFileDto {
    pub book_uuid: String,
    pub title: String,
    pub file_id: i64,
    /// Stored file name only (never a server path).
    pub filename: String,
    pub format: String,
    pub collection_uuid: String,
    pub collection_name: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DuplicateGroupDto {
    pub content_hash: String,
    pub book_count: i64,
    pub file_count: i64,
    pub files: Vec<DuplicateFileDto>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DuplicatesResponse {
    pub groups: Vec<DuplicateGroupDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

/// Full-text body search (`GET /api/v1/search/text`).
#[derive(Debug, Clone, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct TextSearchQuery {
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// One full-text hit. Snippet contract: the ONLY markup in `snippet` is
/// the FTS5 `<b>` highlight; everything else is stored book content
/// (data, never markup). The frontend must sanitize and render every
/// other byte as literal text.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TextSearchHitDto {
    pub book_uuid: String,
    pub book_title: String,
    pub file_id: i64,
    pub file_uuid: String,
    pub chapter_title: Option<String>,
    pub location: Option<String>,
    pub snippet: String,
    pub rank: f64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TextSearchResponse {
    pub items: Vec<TextSearchHitDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}
