//! Stored-row types: `FromRow` query mappings + merge-resolution payload.
//!
//! One module on purpose: these are plain data mappings with tiny
//! `into_domain` converters that mirror the schema. Splitting them
//! across `rows`/`rows2`/`rows_book` scattered that mirror for no gain.

use crate::StorageError;
use lgl_core::{Book, BookFile, Collection, CollectionMode, FileFormat, FileStatus};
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

/// One `shelf_books` membership (shelf + book + position).
#[derive(Debug, Clone, FromRow)]
pub struct ShelfBookRow {
    pub shelf_id: i64,
    pub book_id: i64,
    pub position: i64,
}

/// One `book_assets` row (cover etc.). `source_file_id` is the file the
/// asset was derived from (`NULL` = no provenance, never served).
#[derive(Debug, Clone, FromRow)]
pub struct BookAssetRow {
    pub book_id: i64,
    pub kind: String,
    pub variant: String,
    pub path: String,
    pub source_file_id: Option<i64>,
}

/// Metadata resolved by the server for a merge survivor (conflict rule
/// computed outside storage: Calibre-locked wins, else most-recent,
/// empty never beats non-empty). `authors`/`tags` are the full
/// replacement lists, `identifiers` the full replacement pairs, and
/// `locked_json` the union of every merged book's locked fields as a
/// JSON array. Storage applies it verbatim.
#[derive(Debug, Clone)]
pub struct MergeResolved {
    pub title: String,
    pub title_sort: String,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub publisher: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub source_rating: Option<i64>,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub identifiers: Vec<(String, String)>,
    pub locked_json: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct BookRow {
    pub id: i64,
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series_id: Option<i64>,
    pub series_index: Option<f64>,
    pub publisher_id: Option<i64>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub source_rating: Option<i64>,
    pub hidden: bool,
    pub metadata_locked_json: String,
    /// Provenance envelope (migration 0005): merge survivor
    /// `{"v":1,"merged_from":[...]}`, merge loser
    /// `{"v":1,"merged_into_uuid":"..."}`, split product
    /// `{"v":1,"split_from_uuid":"..."}`, otherwise `{"v":1}`.
    pub provenance_json: String,
    pub added_at: String,
    pub updated_at: String,
}

impl BookRow {
    pub fn into_domain(
        self,
        series: Option<String>,
        publisher: Option<String>,
    ) -> Result<Book, StorageError> {
        let parse = |s: &str| {
            s.parse::<uuid::Uuid>()
                .map_err(|_| StorageError::Corrupt("bad book uuid".to_string()))
        };
        Ok(Book {
            uuid: parse(&self.uuid)?,
            title: self.title,
            title_sort: self.title_sort,
            series,
            series_index: self.series_index,
            publisher,
            pubdate: self.pubdate,
            language: self.language,
            description: self.description,
            source_rating: self.source_rating.map(|r| r as i32),
        })
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct BookFileRow {
    pub id: i64,
    pub uuid: String,
    pub book_id: i64,
    pub collection_id: i64,
    pub rel_path_raw: String,
    pub rel_path_norm: String,
    pub format: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub fingerprint: String,
    pub content_hash: Option<String>,
    pub status: String,
    pub last_seen_at: String,
    pub missing_since: Option<String>,
}

impl BookFileRow {
    pub fn into_domain(
        self,
        book_uuid: &str,
        collection_uuid: &str,
    ) -> Result<BookFile, StorageError> {
        let parse = |s: &str, what: &str| {
            s.parse::<uuid::Uuid>()
                .map_err(|_| StorageError::Corrupt(format!("bad {what} uuid")))
        };
        let format = match self.format.as_str() {
            "epub" => FileFormat::Epub,
            "mobi" => FileFormat::Mobi,
            "azw3" => FileFormat::Azw3,
            other => return Err(StorageError::Corrupt(format!("bad format {other}"))),
        };
        let status = match self.status.as_str() {
            "missing" => FileStatus::Missing,
            _ => FileStatus::Present,
        };
        Ok(BookFile {
            uuid: parse(&self.uuid, "file")?,
            book_uuid: parse(book_uuid, "book")?,
            collection_uuid: parse(collection_uuid, "collection")?,
            rel_path_raw: self.rel_path_raw,
            rel_path_norm: self.rel_path_norm,
            format,
            size: self.size as u64,
            mtime_ns: self.mtime_ns as i128,
            fingerprint: self.fingerprint,
            content_hash: self.content_hash,
            status,
        })
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct OutboxRow {
    pub id: i64,
    pub topic: String,
    pub payload_json: String,
    pub claim: Option<String>,
    pub claimed_until: Option<String>,
    pub attempts: i64,
    pub delivered_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct JobRow {
    pub id: i64,
    pub kind: String,
    pub idempotency_key: String,
    pub payload_json: String,
    pub state: String,
    pub priority: i64,
    pub attempts: i64,
    pub max_attempts: i64,
    pub error: Option<String>,
    pub run_after: String,
    pub lease_until: Option<String>,
    pub worker_claim: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct SearchHit {
    pub book_id: i64,
    pub title: String,
    pub rank: f64,
    pub snippet: String,
}
#[derive(Debug, Clone, FromRow)]
pub struct UserRow {
    pub id: i64,
    pub uuid: String,
    pub username: String,
    pub display_name: Option<String>,
    pub password_hash: Option<String>,
    pub role: String,
    pub disabled: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct SessionRow {
    pub id: String,
    pub prefix: Option<String>,
    pub user_id: i64,
    pub expires_at: String,
    pub absolute_expires_at: Option<String>,
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct TokenRow {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub prefix: Option<String>,
    pub token_hash: String,
    pub scopes: String,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct MemberRow {
    pub user_id: i64,
    pub username: String,
    pub level: String,
    pub granted_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct FieldDefinitionRow {
    pub id: i64,
    pub key: String,
    pub label: String,
    #[sqlx(rename = "type")]
    pub field_type: String,
    pub multi: bool,
    pub owner: String,
    pub config_json: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct FieldValueRow {
    pub book_id: i64,
    pub field_id: i64,
    pub value_json: String,
    pub field_key: String,
}
