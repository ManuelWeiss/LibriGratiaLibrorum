//! `SecureCollectionFs`: the single security-sensitive filesystem port.
//!
//! Path validation and file opening are one operation: callers pass a relative
//! path, the backend opens it descriptor-relative to the collection root
//! handle (`cap-std` `Dir` + `openat2(RESOLVE_BENEATH)` on Linux in Phase 1).
//! Canonicalize-then-open is explicitly NOT a valid backend strategy.
//!
//! Rules enforced by every backend (see security model):
//! - only regular files (reject FIFOs, sockets, devices, ...)
//! - symlinks rejected by default; opt-in follows only beneath the root
//! - callers use `rel_path_raw` for I/O, `rel_path_norm` (NFC) for matching

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RelativePath {
    /// Exact on-disk representation, `/`-separated. Used for all I/O.
    pub raw: String,
    /// NFC-normalized compare key. Used for matching/indexing only.
    pub norm: String,
}

impl RelativePath {
    pub fn new(raw: impl Into<String>, norm: impl Into<String>) -> Self {
        Self {
            raw: raw.into(),
            norm: norm.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileMetadata {
    pub len: u64,
    pub mtime_ns: i128,
    pub is_regular_file: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("path escapes collection root or is otherwise unsafe")]
    UnsafePath,
    #[error("not a regular file")]
    NotRegularFile,
    #[error("not found")]
    NotFound,
    #[error("I/O error: {0}")]
    Io(String),
}

/// The port. `OpenedFile` is backend-defined; Phase 0 keeps it as a path
/// handle placeholder. Phase 1 replaces the body with a real fd-backed type.
#[derive(Debug)]
pub struct OpenedFile {
    pub collection_root: PathBuf,
    pub rel_raw: String,
}

pub trait SecureCollectionFs: Send + Sync {
    fn open_read(&self, relative: &RelativePath) -> Result<OpenedFile, FsError>;
    fn stat(&self, relative: &RelativePath) -> Result<FileMetadata, FsError>;
}
