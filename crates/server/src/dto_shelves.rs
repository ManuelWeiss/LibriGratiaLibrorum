//! Shelf DTOs.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::dto_books::BookDto;

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ShelfDto {
    pub uuid: String,
    pub name: String,
    pub shared: bool,
    /// Count of visible books on the shelf (post-filter).
    pub book_count: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ShelfDetailDto {
    pub uuid: String,
    pub name: String,
    pub shared: bool,
    pub book_count: i64,
    /// Visible books on the shelf, in shelf order.
    pub books: Vec<BookDto>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateShelfRequest {
    pub name: String,
    #[serde(default)]
    pub shared: bool,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ShelfBookRequest {
    pub book_uuid: String,
}

/// Batch add: `book_uuids` are de-duplicated (first occurrence wins)
/// and already-present books are no-ops (idempotent). At most 100
/// entries; an empty, oversized, or blank-entry batch is 400
/// `invalid_input`. Any invisible/nonexistent uuid rejects the whole
/// batch 422 `not_addable` with zero writes (all-or-nothing, same
/// semantics as bulk-edit).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"book_uuids": ["00000000-0000-7000-8000-000000000001", "00000000-0000-7000-8000-000000000002"]}))] // inline example
pub struct ShelfBooksBatchRequest {
    pub book_uuids: Vec<String>,
}
