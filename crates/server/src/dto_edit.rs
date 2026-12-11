//! Metadata-edit DTOs (patch / bulk-edit / merge / split).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Metadata patch (scalars + relations). Every field is optional:
/// absent means unchanged, explicit `null` clears the field (scalar
/// nullable fields) or the relation (empty list/map), a value sets it.
/// Relation fields mirror the formats/storage layer exactly: `authors`
/// is a list of author names in order (OPF creators, `book_authors`),
/// `tags` is a list of tag names (OPF subjects, `book_tags`), and
/// `identifiers` is a scheme → value map (OPF identifiers, the
/// `identifiers` table). Unknown fields are rejected 400.
/// `title_sort` is never accepted: it is recomputed from `title`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BookPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub series: Option<Option<String>>,
    #[serde(default)]
    pub series_index: Option<Option<f64>>,
    #[serde(default)]
    pub publisher: Option<Option<String>>,
    #[serde(default)]
    pub pubdate: Option<Option<String>>,
    #[serde(default)]
    pub language: Option<Option<String>>,
    #[serde(default)]
    pub description: Option<Option<String>>,
    #[serde(default)]
    pub source_rating: Option<Option<i64>>,
    /// Full replacement author list in order; `[]` or `null` clears.
    #[serde(default)]
    pub authors: Option<Option<Vec<String>>>,
    /// Full replacement tag list; `[]` or `null` clears.
    #[serde(default)]
    pub tags: Option<Option<Vec<String>>>,
    /// Full replacement identifier map (scheme → value); `{}` or `null`
    /// clears.
    #[serde(default)]
    pub identifiers: Option<Option<std::collections::BTreeMap<String, String>>>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkEditRequest {
    pub uuids: Vec<String>,
    pub patch: BookPatch,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BulkEditResponse {
    pub updated: i64,
    pub uuids: Vec<String>,
}

/// Merge request: `book_uuids` are de-duplicated (first occurrence
/// wins). The survivor is `into` when given (it must appear in
/// `book_uuids`), otherwise the first listed uuid. At most 20 entries
/// (else 400); fewer than 2 distinct books is 400. Any
/// invisible/nonexistent/hidden book or missing write on any affected
/// collection rejects the whole merge 422 `not_editable` with zero
/// writes (all-or-nothing, same semantics as bulk-edit).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"book_uuids": ["00000000-0000-7000-8000-000000000001", "00000000-0000-7000-8000-000000000002"]}))]
pub struct MergeRequest {
    pub book_uuids: Vec<String>,
    #[serde(default)]
    pub into: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MergeResponse {
    pub survivor_uuid: String,
    /// The absorbed (now hidden) books, in listed order.
    pub merged_from: Vec<String>,
}

/// Split request: `file_ids` are `book_files.id` rows of the source
/// book (de-duplicated, first occurrence wins). Every id must name a
/// `present` file of the source and at least one `present` file must
/// remain on the source (else 422 `not_editable`, generic — no oracle
/// on which id failed). An empty list is 400.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"file_ids": [1, 2]}))]
pub struct SplitRequest {
    pub file_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SplitResponse {
    pub source_uuid: String,
    pub new_book_uuid: String,
    pub file_ids: Vec<i64>,
}
