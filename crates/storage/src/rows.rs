//! Row types returned by the visible-* queries.

use crate::StorageError;
use lgl_core::{Collection, CollectionMode};
use sqlx::FromRow;

#[derive(Debug, Clone, FromRow)]
pub struct CollectionRow {
    pub id: i64,
    pub uuid: String,
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub follow_symlinks: bool,
    pub scan_interval_secs: Option<i64>,
    pub settings_json: String,
    pub owner_user_id: Option<String>,
    pub created_at: String,
}

impl CollectionRow {
    pub fn into_domain(self) -> Result<Collection, StorageError> {
        let parse = |s: &str, what: &str| {
            s.parse::<uuid::Uuid>()
                .map_err(|_| StorageError::Corrupt(format!("bad {what} uuid")))
        };
        Ok(Collection {
            uuid: parse(&self.uuid, "collection")?,
            name: self.name,
            root_path: self.root_path,
            mode: match self.mode.as_str() {
                "managed" => CollectionMode::Managed,
                _ => CollectionMode::Readonly,
            },
            follow_symlinks: self.follow_symlinks,
            owner_user_id: self.owner_user_id.map(|s| parse(&s, "owner")).transpose()?,
        })
    }
}

/// One readable collection + access level + post-filter present-book count.
#[derive(Debug, Clone, FromRow)]
pub struct VisibleCollection {
    pub id: i64,
    pub uuid: String,
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub follow_symlinks: bool,
    pub scan_interval_secs: Option<i64>,
    pub settings_json: String,
    pub owner_user_id: Option<String>,
    pub created_at: String,
    pub level: String,
    pub book_count: i64,
}

/// One book from the authz-filtered list (names already joined).
#[derive(Debug, Clone, FromRow)]
pub struct VisibleBookRow {
    pub id: i64,
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series_name: Option<String>,
    pub series_index: Option<f64>,
    pub publisher_name: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub source_rating: Option<i64>,
    pub authors: Option<String>,
    /// Raw stored relative path of the first `present` file the caller
    /// may read (filter-then-first in SQL, same `collection_access` rule
    /// as the list filter — never a global pick), `None` when the caller
    /// can read no file of the book. The server turns this into the
    /// `file_name` basename; the raw path is never exposed.
    pub first_file_rel_path_raw: Option<String>,
}

/// One readable present file of a visible book (detail file list).
#[derive(Debug, Clone, FromRow)]
pub struct VisibleBookFileRow {
    pub id: i64,
    pub format: String,
    pub size: i64,
    pub rel_path_raw: String,
}

/// One downloadable file row plus its collection's on-disk root.
#[derive(Debug, Clone, FromRow)]
pub struct VisibleDownloadRow {
    pub file_id: i64,
    pub book_id: i64,
    pub collection_id: i64,
    pub rel_path_raw: String,
    pub rel_path_norm: String,
    pub format: String,
    pub size: i64,
    pub root_path: String,
    pub follow_symlinks: bool,
}

/// Cover asset the actor may read (`asset_path` is the content-addressed
/// cache file name under `<data_dir>/cache`, never a server path).
#[derive(Debug, Clone, FromRow)]
pub struct VisibleCoverRow {
    pub book_id: i64,
    pub asset_path: String,
}

/// One search hit: the visible-book columns plus FTS rank + snippet.
#[derive(Debug, Clone, FromRow)]
pub struct SearchRow {
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series_name: Option<String>,
    pub series_index: Option<f64>,
    pub publisher_name: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub source_rating: Option<i64>,
    pub authors: Option<String>,
    /// Same filter-then-first raw path as
    /// [`VisibleBookRow::first_file_rel_path_raw`]: the first `present`
    /// file the caller may read, `None` when none is readable.
    pub first_file_rel_path_raw: Option<String>,
    pub rank: f64,
    pub snippet: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct FacetCount {
    pub name: String,
    pub count: i64,
}

/// Facet aggregates over the whole post-filter search match set.
#[derive(Debug, Clone, Default)]
pub struct SearchFacets {
    pub authors: Vec<FacetCount>,
    pub series: Vec<FacetCount>,
    pub languages: Vec<FacetCount>,
    pub formats: Vec<FacetCount>,
}

#[derive(Debug, Clone, FromRow)]
pub struct MissingRow {
    pub book_uuid: String,
    pub title: String,
    pub file_id: i64,
    pub rel_path_raw: String,
    pub missing_since: Option<String>,
    pub collection_uuid: String,
    pub collection_name: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct DuplicateFileRow {
    pub book_uuid: String,
    pub title: String,
    pub file_id: i64,
    pub rel_path_raw: String,
    pub format: String,
    pub collection_uuid: String,
    pub collection_name: String,
}

#[derive(Debug, Clone)]
pub struct DuplicateGroup {
    pub content_hash: String,
    pub book_count: i64,
    pub files: Vec<DuplicateFileRow>,
}

#[derive(Debug, Clone, FromRow)]
pub struct ShelfRow {
    pub id: i64,
    pub uuid: String,
    pub user_id: i64,
    pub name: String,
    pub shared: bool,
}

#[derive(Debug, Clone, FromRow)]
pub struct ShelfWithCount {
    pub id: i64,
    pub uuid: String,
    pub user_id: i64,
    pub name: String,
    pub shared: bool,
    pub book_count: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfBookAdd {
    Added,
    ShelfNotFound,
    BookNotVisible,
}

/// One `user_book_state` row (per-user rating/progress on a book).
/// `updated_at` is ISO-8601 UTC text (`datetime('now')`); lexicographic
/// comparison is chronological. Merge keeps the most-recent row per
/// user; split moves the row only when `progress_json` names a file
/// that moves (see `Tx::split_book`).
#[derive(Debug, Clone, FromRow)]
pub struct UserBookStateRow {
    pub user_id: i64,
    pub book_id: i64,
    pub status: Option<String>,
    pub rating: Option<i64>,
    pub progress_json: Option<String>,
    pub updated_at: String,
}
