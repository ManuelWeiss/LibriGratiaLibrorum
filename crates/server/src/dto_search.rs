//! Search / missing / duplicate DTOs.

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[derive(Debug, Clone, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SearchHitDto {
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub publisher: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub source_rating: Option<i64>,
    pub authors: Option<String>,
    /// Display fallback, same rule as [`crate::dto_books::BookDto::file_name`]: basename
    /// (never a path) of the first `present` file the caller may read,
    /// or `null` when none is readable.
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
    pub rank: f64,
    pub snippet: String,
}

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
