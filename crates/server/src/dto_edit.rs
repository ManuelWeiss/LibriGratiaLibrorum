//! Metadata-edit DTOs (patch / bulk-edit / merge / split).

use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;

/// Shared tri-state deserializer for every nullable `BookPatch` field.
///
/// Plain `Option<Option<T>>` collapses JSON `null` into outer `None`
/// (absent/keep), so an explicit clear looks identical to a missing
/// key. This visitor restores the contract: missing key → `None`
/// (keep, via `#[serde(default)]`), explicit `null` → `Some(None)`
/// (clear), value → `Some(Some(v))` (set). `deserialize_with` only
/// runs when the key is present, so deserializing `Option<T>` here
/// and re-wrapping yields exactly that split for every `T`.
pub(crate) fn deserialize_opt_opt<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    match Option::<T>::deserialize(deserializer)? {
        None => Ok(Some(None)),
        Some(value) => Ok(Some(Some(value))),
    }
}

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
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub series: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub series_index: Option<Option<f64>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub publisher: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub pubdate: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub language: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub description: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub source_rating: Option<Option<i64>>,
    /// Full replacement author list in order; `[]` or `null` clears.
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub authors: Option<Option<Vec<String>>>,
    /// Full replacement tag list; `[]` or `null` clears.
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    pub tags: Option<Option<Vec<String>>>,
    /// Full replacement identifier map (scheme → value); `{}` or `null`
    /// clears.
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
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

/// Whole-book move request (`POST /api/v1/books/move`): move whole
/// books (book uuids = all their present files; file-level moves
/// follow split semantics and are out of scope) to a destination
/// collection named like a scan (`dest_collection`), in one of
/// three modes (`transfer` | `physical` | `copy`, plan §2.2):
/// `transfer` copies no bytes (each present file must verifiably
/// still exist under the destination root — overlapping/nested
/// roots); `physical` (managed → managed) copies to the same
/// relative path under the destination root, hash-verifies, re-homes
/// in one transaction, then deletes the source bytes; `copy` (into a
/// managed destination) does the same minus the source delete (new
/// file row, source untouched). Any other `mode` value is 422
/// `not_yet_supported` (never silently accepted). Larger batches
/// are 400 `invalid_input` (cap checked before de-duplication);
/// uuids are de-duplicated. The work is queued as one `move_files`
/// job, all-or-nothing validation up front.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"book_uuids": ["00000000-0000-7000-8000-000000000001"], "dest_collection": "dst", "mode": "transfer"}))]
pub struct MoveRequest {
    pub book_uuids: Vec<String>,
    pub dest_collection: String,
    pub mode: String,
}

/// One queued `move_files` job (202 Accepted): `job_id` and its
/// `state` (`queued` at creation, the local terminal states after the
/// server background worker runs it).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MoveResponse {
    pub job_id: i64,
    pub state: String,
}
