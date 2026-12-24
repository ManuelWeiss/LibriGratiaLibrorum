//! Book DTOs (list / detail / files).

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// One author of a book: the stored `name` (verbatim, e.g.
/// "Flanagan, John") and the surname-aware `sort` key computed at
/// ingest ("Flanagan John" for "John Flanagan", verbatim for inverted
/// names). `authors` is an ordered list in `book_authors.position`
/// order; an empty list means the book has no authors (it replaces the
/// old `null` display string). Display code joins names with ", ".
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AuthorRef {
    pub name: String,
    pub sort: String,
}

impl From<lgl_storage::AuthorRef> for AuthorRef {
    fn from(a: lgl_storage::AuthorRef) -> Self {
        Self {
            name: a.name,
            sort: a.sort,
        }
    }
}

/// Define one book DTO sharing the core book fields (list / detail /
/// search hits carry the same nine-on-the-wire fields; each DTO adds
/// its own trailing fields). The field list is written once here so
/// the fold stays in lockstep (serde order, utoipa schema, and the
/// mapping helpers in `books` / `search`).
macro_rules! book_core_struct {
    ($name:ident, { $($extra:tt)* }) => {
        #[derive(Debug, Clone, Serialize, ToSchema)]
        pub struct $name {
            pub uuid: String,
            pub title: String,
            pub title_sort: String,
            pub series: Option<String>,
            pub series_index: Option<f64>,
            pub publisher: Option<String>,
            pub pubdate: Option<String>,
            pub language: Option<String>,
            pub source_rating: Option<i64>,
            pub authors: Vec<AuthorRef>,
            $($extra)*
        }
    };
}
pub(crate) use book_core_struct;

book_core_struct!(BookDto, {
    /// Display fallback for books with no metadata: basename (never a
    /// path) of the first `present` file the caller may read (same
    /// `collection_access` rule as the list filter — the lookup is
    /// filtered before the pick, never a global first file), or `null`
    /// when the caller can read no file of the book. Clients render
    /// `title || file_name || "Untitled"`.
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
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
    /// Limit the listing to one collection by NAME (Phase 6): the
    /// name must be one the caller may read (admins: any); unknown and
    /// unreadable names both answer 400 `invalid_input`.
    pub collection: Option<String>,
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

book_core_struct!(BookDetailDto, {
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
    /// Whether the caller may edit this book's metadata: write on ≥1
    /// collection holding a `present` file of the book (the single-edit
    /// PATCH gate — `book_is_writable`, not a new rule; admins: any
    /// present file). UI gating only: the server re-checks on PATCH.
    pub editable: bool,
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
