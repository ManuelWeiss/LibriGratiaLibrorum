//! Continue Reading DTOs (Phase 6, `/api/v1/reading`).

use serde::Serialize;
use utoipa::ToSchema;

use crate::dto_books::{AuthorRef, book_core_struct};

book_core_struct!(ReadingItemDto, {
    /// Display fallback, same rule as [`crate::dto_books::BookDto::file_name`]: basename
    /// (never a path) of the first `present` file the caller may read,
    /// or `null` when none is readable.
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
    /// The `book_files.id` the stored reading position belongs to
    /// (`null` when the blob carries none). Clients deep-link into the
    /// reader with it (`/reader/{uuid}?file={file_id}`).
    #[schema(example = 7)]
    pub file_id: Option<i64>,
    /// The caller's per-user rating (`user_book_state.rating`,
    /// 0..=10; never the global `source_rating`).
    #[schema(example = 8)]
    pub user_rating: Option<i64>,
    /// The caller's reading percent (0..=100); always present here
    /// (in progress, not started books are excluded by the query).
    #[schema(example = 42.5)]
    pub progress_percent: Option<f64>,
    /// Server time of the caller's last progress/rating write
    /// (ISO-8601 UTC).
    #[schema(example = "2026-12-14 00:00:00")]
    pub progress_updated_at: Option<String>,
});

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ReadingResponse {
    pub items: Vec<ReadingItemDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}
