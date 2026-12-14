//! Progress-sync DTOs (`GET`/`PUT /api/v1/books/{uuid}/progress`).
//!
//! KOReader/Kobo compatibility surface (documented mapping —
//! no third-party auth: session cookie or `Authorization: Bearer`
//! with the same rules as every other route; PUT requires the
//! `write` scope, GET the `read` scope):
//! - `percent` (0..=100 float) is KOReader `percent` and Kobo
//!   `percentRead`.
//! - `cfi` (EPUB CFI, e.g. `epubcfi(/6/4!/4/2:0)`) is the web reader
//!   locator and the Kobo locator string.
//! - `page` (1-based KOReader page) round-trips for KOReader peers;
//!   the web reader ignores it.
//! - `position_hex` is an opaque KOReader/Kobo hex locator stored
//!   verbatim (never parsed, never executed).
//! - `rating` (0..=10) is the per-user rating from
//!   `user_book_state.rating`, mirroring `source_rating`'s 0..=10
//!   convention (see `dto_edit` / `edit_validate`).
//!
//! `file_id` + `file_uuid` (portable) annotate which file of the book
//! the position refers to; both name `book_files` rows and must
//! belong to the book. `updated_at` is always the server clock
//! (`datetime('now')`) — client timestamps are never trusted.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::dto_edit::deserialize_opt_opt;

/// Per-user reading position + rating for one book. A book that was
/// never read has every optional field `null` (200 with an empty
/// position — never 404: visibility is the only 404 on this route).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProgressDto {
    #[schema(example = "00000000-0000-7000-8000-000000000001")]
    pub book_uuid: String,
    /// `book_files.id` the position refers to (optional annotation).
    #[schema(example = 1)]
    pub file_id: Option<i64>,
    /// Portable `book_files.uuid` form of [`ProgressDto::file_id`].
    #[schema(example = "00000000-0000-7000-8000-000000000002")]
    pub file_uuid: Option<String>,
    /// EPUB CFI locator (Kobo `locator`). The web reader restores
    /// with `rendition.display(cfi)`.
    #[schema(example = "epubcfi(/6/4!/4/2:0)")]
    pub cfi: Option<String>,
    /// KOReader page number (1-based). Round-trips for KOReader
    /// peers; the web reader ignores it.
    #[schema(example = 42)]
    pub page: Option<i64>,
    /// Reading percent, 0..=100 (KOReader `percent`, Kobo
    /// `percentRead`). Out-of-range is 400 `invalid_input` (never
    /// clamped — clamping would hide a broken client).
    #[schema(example = 42.5)]
    pub percent: Option<f64>,
    /// Opaque KOReader/Kobo hex locator, stored verbatim.
    #[schema(example = "0000000000000001")]
    pub position_hex: Option<String>,
    /// Per-user rating, 0..=10 (`null` = unrated). Mirrors
    /// `source_rating`'s range; the two are never mixed (global
    /// imported rating vs this user's rating).
    #[schema(example = 8)]
    pub rating: Option<i64>,
    /// Server time of the last write (ISO-8601 UTC text,
    /// `datetime('now')`); `null` when never written.
    #[schema(example = "2026-12-14 00:00:00")]
    pub updated_at: Option<String>,
}

/// Partial position update. Every field is tri-state (same convention
/// as `BookPatch`): absent = keep the stored value, explicit `null` =
/// clear it, a value = set it. This keeps device sync lossless: the
/// web reader reporting `cfi`/`percent` never erases a KOReader
/// `page` or a rating, and the rating UI never erases progress.
/// An empty `{}` is a valid no-op returning the current state.
/// `file_id` + `file_uuid` are one annotation (both set together);
/// either must name a `book_files` row of this book, else 400.
/// Unknown fields are rejected 400.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"file_id": 1, "cfi": "epubcfi(/6/4!/4/2:0)", "percent": 42.5, "rating": 8}))]
pub struct PutProgressRequest {
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub file_id: Option<Option<i64>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub file_uuid: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub cfi: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub page: Option<Option<i64>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub percent: Option<Option<f64>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub position_hex: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub rating: Option<Option<i64>>,
}

impl PutProgressRequest {
    /// True when no key was present at all (empty `{}`).
    pub(crate) fn is_empty(&self) -> bool {
        self.file_id.is_none()
            && self.file_uuid.is_none()
            && self.cfi.is_none()
            && self.page.is_none()
            && self.percent.is_none()
            && self.position_hex.is_none()
            && self.rating.is_none()
    }
}
