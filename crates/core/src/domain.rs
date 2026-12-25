//! Domain entities: collections, books, files, users.
//!
//! Storage rows mirror these types; unit=rowid ids stay inside storage while
//! [`crate::PublicId`] UUIDs are the external references.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Read-only: never written to by the server (may be mounted `:ro`).
/// Managed: uploads, deletes and metadata write-back allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CollectionMode {
    Readonly,
    Managed,
}

/// Physical file format we accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileFormat {
    Epub,
    Mobi,
    Azw3,
}

impl FileFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            FileFormat::Epub => "epub",
            FileFormat::Mobi => "mobi",
            FileFormat::Azw3 => "azw3",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "epub" => Some(FileFormat::Epub),
            "mobi" => Some(FileFormat::Mobi),
            "azw3" => Some(FileFormat::Azw3),
            _ => None,
        }
    }
}

/// Lifecycle of a physical file row. Rows are never hard-deleted by scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileStatus {
    Present,
    Missing,
}

/// A registered library root. For `backend == "local"` the root is a
/// filesystem directory (`root_path` is `Some`); for `backend == "s3"`
/// the root is a bucket + key prefix (`root_path` is `None` and the
/// `s3_*` fields describe the object location). `root_path` is never a
/// display string for s3 rows: it stays NULL in the database and here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Collection {
    pub uuid: Uuid,
    pub name: String,
    pub root_path: Option<String>,
    pub mode: CollectionMode,
    pub follow_symlinks: bool,
    pub owner_user_id: Option<Uuid>,
    /// `"local"` or `"s3"` (mirrors `collections.backend`).
    pub backend: String,
    pub s3_bucket: Option<String>,
    pub s3_prefix: Option<String>,
    pub s3_region: Option<String>,
    pub s3_endpoint: Option<String>,
}

/// A logical book: what users browse. Survives file moves and renames.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Book {
    pub uuid: Uuid,
    pub title: String,
    pub title_sort: String,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub publisher: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    /// Imported/provider rating. Per-user ratings live in user state.
    pub source_rating: Option<i32>,
}

/// One physical file belonging to a book, relative to its collection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookFile {
    pub uuid: Uuid,
    pub book_uuid: Uuid,
    pub collection_uuid: Uuid,
    /// Exact on-disk representation. Used for all I/O.
    pub rel_path_raw: String,
    /// NFC-normalized compare key. Matching/indexing only, never I/O.
    pub rel_path_norm: String,
    pub format: FileFormat,
    pub size: u64,
    pub mtime_ns: i128,
    /// Cheap change-detection fingerprint: size + first/last 64 KB hash.
    pub fingerprint: String,
    /// Full blake3 content hash. Computed lazily; required for move detection.
    pub content_hash: Option<String>,
    pub status: FileStatus,
}

/// Minimal user record for ownership and attribution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub uuid: Uuid,
    pub username: String,
    pub display_name: Option<String>,
    pub admin: bool,
}
