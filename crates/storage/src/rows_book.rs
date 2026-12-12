//! Stored-row types (`BookRow`, `BookFileRow`) + merge-resolution payload.

use crate::StorageError;
use lgl_core::{Book, BookFile, FileFormat, FileStatus};
use sqlx::FromRow;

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
