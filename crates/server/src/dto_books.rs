//! Book DTOs (list / detail / files).

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BookDto {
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
    /// Display fallback for books with no metadata: basename (never a
    /// path) of the first `present` file the caller may read (same
    /// `collection_access` rule as the list filter — the lookup is
    /// filtered before the pick, never a global first file), or `null`
    /// when the caller can read no file of the book. Clients render
    /// `title || file_name || "Untitled"`.
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BookListResponse {
    pub items: Vec<BookDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct BookListQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// One readable file of a book (download target). `filename` is the
/// stored file name only (never a server path); the full relative path
/// and collection root are never exposed.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BookFileDto {
    pub id: i64,
    pub filename: String,
    pub format: String,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BookDetailDto {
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
    /// Display fallback, same rule as [`BookDto::file_name`]: basename
    /// (never a path) of the first `present` file the caller may read,
    /// or `null` when none is readable. Clients render
    /// `title || file_name || "Untitled"`.
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
    /// Tags for the book, ordered by name (empty when none).
    pub tags: Vec<String>,
    /// Identifiers for the book as a scheme → value map (empty when none).
    pub identifiers: std::collections::BTreeMap<String, String>,
    /// Only files the caller may read (present + readable collection).
    pub files: Vec<BookFileDto>,
}
