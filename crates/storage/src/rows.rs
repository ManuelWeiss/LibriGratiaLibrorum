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
    /// `None` only for `backend == "s3"` rows (migration 0012: the
    /// local root is NULL there, never a display string). Local rows
    /// always carry `Some`.
    pub root_path: Option<String>,
    pub mode: String,
    pub follow_symlinks: bool,
    pub scan_interval_secs: Option<i64>,
    pub settings_json: String,
    pub owner_user_id: Option<String>,
    pub created_at: String,
    /// `"local"` or `"s3"` (mirrors `collections.backend`).
    pub backend: String,
    pub s3_bucket: Option<String>,
    pub s3_prefix: Option<String>,
    pub s3_region: Option<String>,
    pub s3_endpoint: Option<String>,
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
            backend: self.backend,
            s3_bucket: self.s3_bucket,
            s3_prefix: self.s3_prefix,
            s3_region: self.s3_region,
            s3_endpoint: self.s3_endpoint,
        })
    }
}

/// One readable collection + access level + post-filter present-book count.
#[derive(Debug, Clone, FromRow)]
pub struct VisibleCollection {
    pub id: i64,
    pub uuid: String,
    pub name: String,
    pub root_path: Option<String>,
    pub mode: String,
    pub follow_symlinks: bool,
    pub scan_interval_secs: Option<i64>,
    pub settings_json: String,
    pub owner_user_id: Option<String>,
    pub created_at: String,
    pub backend: String,
    pub s3_bucket: Option<String>,
    pub s3_prefix: Option<String>,
    pub s3_region: Option<String>,
    pub s3_endpoint: Option<String>,
    pub level: String,
    pub book_count: i64,
}

/// One author of a book: the stored `name` (verbatim) plus the
/// surname-aware `sort` key computed at ingest (see
/// [`crate::exec::author_sort_key`]). List/detail/search rows carry an
/// ordered `Vec<AuthorRef>` in `book_authors.position` order; an empty
/// vec means the book has no authors.
#[derive(Debug, Clone)]
pub struct AuthorRef {
    pub name: String,
    pub sort: String,
}

/// One book from the authz-filtered list. `authors` is filled by a
/// batch author lookup (one query per page, `WHERE book_id IN (...)`,
/// ordered by position) rather than by the row SELECT, so it is skipped
/// by sqlx and never a `GROUP_CONCAT` string.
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
    #[sqlx(skip)]
    pub authors: Vec<AuthorRef>,
    /// Raw stored relative path of the first `present` file the caller
    /// may read (filter-then-first in SQL, same `collection_access` rule
    /// as the list filter — never a global pick), `None` when the caller
    /// can read no file of the book. The server turns this into the
    /// `file_name` basename; the raw path is never exposed.
    pub first_file_rel_path_raw: Option<String>,
}

/// One in-progress book for the Continue Reading listing: the same
/// display fields as [`VisibleBookRow`] plus the caller's raw
/// `progress_json` blob (the server parses it with `parse_progress`
/// for percent + file annotation) and the row's `updated_at`.
#[derive(Debug, Clone, FromRow)]
pub struct ReadingRow {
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
    #[sqlx(skip)]
    pub authors: Vec<AuthorRef>,
    /// Same rule as [`VisibleBookRow::first_file_rel_path_raw`].
    pub first_file_rel_path_raw: Option<String>,
    pub progress_json: Option<String>,
    pub progress_updated_at: String,
    pub rating: Option<i64>,
}

/// One readable present file of a visible book (detail file list).
#[derive(Debug, Clone, FromRow)]
pub struct VisibleBookFileRow {
    pub id: i64,
    pub format: String,
    pub size: i64,
    pub rel_path_raw: String,
}

/// One downloadable file row plus its collection's backend location.
/// `root_path` is `Some` only for local collections; s3 collections
/// carry `None` there plus the bucket/prefix fields (Slice 3+ resolves
/// those; this slice never opens them).
#[derive(Debug, Clone, FromRow)]
pub struct VisibleDownloadRow {
    pub file_id: i64,
    pub book_id: i64,
    pub collection_id: i64,
    pub rel_path_raw: String,
    pub rel_path_norm: String,
    pub format: String,
    pub size: i64,
    pub root_path: Option<String>,
    pub follow_symlinks: bool,
    pub backend: String,
    pub s3_bucket: Option<String>,
    pub s3_prefix: Option<String>,
    pub s3_region: Option<String>,
    pub s3_endpoint: Option<String>,
}

/// Cover asset the actor may read (`asset_path` is the content-addressed
/// cache file name under `<data_dir>/cache`, never a server path).
#[derive(Debug, Clone, FromRow)]
pub struct VisibleCoverRow {
    pub book_id: i64,
    pub asset_path: String,
}

/// One search hit: the visible-book columns plus FTS rank + snippet.
/// `book_id` selects from `b.id` (not exposed to the API) so the page's
/// authors can be batch-loaded; `authors` is skipped by sqlx and filled
/// in Rust (see [`VisibleBookRow`]).
#[derive(Debug, Clone, FromRow)]
pub struct SearchRow {
    pub book_id: i64,
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series_name: Option<String>,
    pub series_index: Option<f64>,
    pub publisher_name: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub source_rating: Option<i64>,
    #[sqlx(skip)]
    pub authors: Vec<AuthorRef>,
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
    /// Reference-transfer history (migration 0006): a versioned JSON
    /// object `{"v":1,"transferred_from":[{collection_id, rel_path_raw,
    /// rel_path_norm, content_hash}, ...]}` on the row that now fronts
    /// the bytes. Past transfers are appended, never cleared: every
    /// prior source collection must keep suppressing the bytes still
    /// on disk under its root. `NULL` for files never transferred.
    pub transferred_from_json: Option<String>,
}

/// One flattened reference-transfer marker entry: which collection the
/// bytes were transferred out of, at which relative path, with which
/// full hash. The scanner loads every entry once per scan
/// ([`Db::list_transferred_marks`]) and skips a fresh candidate whose
/// (collection, raw path, hash) match exactly.
#[derive(Debug, Clone, PartialEq)]
pub struct TransferredMark {
    pub source_collection_id: i64,
    pub rel_path_raw: String,
    pub rel_path_norm: String,
    pub content_hash: String,
}

/// One file to re-home under the destination collection (storage
/// executes the plan; the server resolves it). The marker `entry` is
/// the source (collection, raw, norm, verified hash) history stamped
/// onto the moved row. `verified_hash` is the byte hash confirmed at
/// the destination path; when the stored row has no hash yet it is
/// backfilled from it (mirrors scan refresh).
#[derive(Debug, Clone, PartialEq)]
pub struct FileMove {
    pub file_id: i64,
    pub from_book_id: i64,
    pub from_collection_id: i64,
    pub from_raw: String,
    pub from_norm: String,
    pub dest_book_id: i64,
    pub dest_collection_id: i64,
    pub dest_raw: String,
    pub dest_norm: String,
    pub verified_hash: String,
    pub entry_collection_id: i64,
    pub entry_raw: String,
    pub entry_norm: String,
    pub entry_hash: String,
}

/// One copy to land under the destination collection (storage
/// executes the plan; the server resolves it). The source row is
/// kept untouched: the new row mirrors the verified source bytes
/// (`content_hash`, `format`), takes the destination stat captured
/// after the staged copy (`size`, `mtime_ns`) and the scanner's own
/// fingerprint of those dest bytes (`fingerprint`). `file_id` +
/// `from_*` identify the source row for in-transaction re-validation
/// (a file that changed since planning is
/// [`StorageError::InvalidInput`], never a silent duplicate).
#[derive(Debug, Clone, PartialEq)]
pub struct FileCopy {
    pub file_id: i64,
    pub from_book_id: i64,
    pub from_collection_id: i64,
    pub from_raw: String,
    pub from_norm: String,
    pub dest_book_id: i64,
    pub dest_collection_id: i64,
    pub dest_raw: String,
    pub dest_norm: String,
    pub format: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub fingerprint: String,
    pub content_hash: String,
}

/// One source row that collapses into an already-tracked destination
/// row (same bytes at the alias path: the dest row already represents
/// the file). The source row is deleted and its transfer history entry
/// is appended to the survivor row (the row that keeps fronting the
/// bytes), so every prior source collection stays suppressed.
#[derive(Debug, Clone, PartialEq)]
pub struct FileJoin {
    pub file_id: i64,
    pub survivor_file_id: i64,
    pub entry_collection_id: i64,
    pub entry_raw: String,
    pub entry_norm: String,
    pub entry_hash: String,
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
    /// The user who enqueued this job over HTTP, or NULL for
    /// CLI/system/watcher jobs (migration 0008). NULL-initiator jobs
    /// are admin-visible only.
    pub initiator_user_id: Option<i64>,
}

#[derive(Debug, Clone, FromRow)]
pub struct SearchHit {
    pub book_id: i64,
    pub title: String,
    pub rank: f64,
    pub snippet: String,
}

/// One full-text chunk to index (the storage shape; the formats chunker
/// produces the same shape over extracted text).
#[derive(Debug, Clone)]
pub struct TextChunk {
    pub chapter_title: Option<String>,
    pub location: String,
    pub chunk_index: i64,
    pub content: String,
}

/// One full-text search hit. `snippet` is stored book content with the
/// ONLY markup being the FTS5 `<b>` highlight — pure data, never
/// interpreted as HTML elsewhere (the frontend sanitizes it and must
/// treat every other byte as literal text).
#[derive(Debug, Clone, FromRow)]
pub struct TextHit {
    pub chunk_id: i64,
    pub book_uuid: String,
    pub book_title: String,
    pub file_id: i64,
    pub file_uuid: String,
    pub chapter_title: Option<String>,
    pub location: Option<String>,
    pub snippet: String,
    pub rank: f64,
}

/// Full text row search result (Phase B): Phase A-shaped metadata plus
/// per-source scores and the fused score. `fts_rank` is the BM25 value
/// (lower = better) when the chunk matched FTS; `vec_score` is the cosine
/// (higher = closer) when it ranked by vector; `fused_score` is the value
/// in the `rank` field of the API response for the active mode (BM25 for
/// `fulltext`, cosine for `semantic`, RRF for `hybrid`). When embeddings
/// are disabled `vec_score` is always `None`.
#[derive(Debug, Clone, FromRow)]
pub struct TextSearchHit {
    pub chunk_id: i64,
    pub book_uuid: String,
    pub book_title: String,
    pub file_id: i64,
    pub file_uuid: String,
    pub chapter_title: Option<String>,
    pub location: Option<String>,
    pub snippet: String,
    pub fts_rank: Option<f64>,
    pub vec_score: Option<f64>,
    pub fused_score: f64,
}

/// Search mode requested on (and reported back by) `GET /api/v1/search/text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSearchMode {
    Fulltext,
    Semantic,
    Hybrid,
}

impl TextSearchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            TextSearchMode::Fulltext => "fulltext",
            TextSearchMode::Semantic => "semantic",
            TextSearchMode::Hybrid => "hybrid",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "fulltext" => Some(Self::Fulltext),
            "semantic" => Some(Self::Semantic),
            "hybrid" => Some(Self::Hybrid),
            _ => None,
        }
    }
}

/// Index state of one file: text fingerprint + embedding identity.
#[derive(Debug, Clone)]
pub struct ChunkIndexState {
    pub fingerprint: Option<String>,
    pub embedding_identity: Option<String>,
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

/// One pending (or dismissed) merge-suggestion group (migration 0007):
/// the deterministic `group_key`, why it matched (`identifier` |
/// `title_author`), the confidence `score` (1.0 / 0.9), human-readable
/// `detail` provenance, and its lifecycle `state`.
#[derive(Debug, Clone, FromRow)]
pub struct SuggestionRow {
    pub id: i64,
    pub group_key: String,
    pub reason: String,
    pub score: f64,
    pub detail: String,
    pub state: String,
    pub created_at: String,
}

/// One listable suggestion: its row plus every member as the caller's
/// visible book rows (author-aggregated, first-readable-file raw path —
/// the server turns the path into the `file_name` basename). Members are
/// ordered by `title_sort, id`; `book_count` equals the stored member
/// count (the listing is strictly visible: a group with any invisible
/// member is never returned, so the two counts always agree here).
#[derive(Debug, Clone)]
pub struct SuggestionGroup {
    pub suggestion: SuggestionRow,
    pub books: Vec<VisibleBookRow>,
}
