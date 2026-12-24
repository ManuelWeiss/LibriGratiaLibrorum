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
    /// Filesystem device/inode where available (forensics only, never identity).
    pub dev: u64,
    pub ino: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("path escapes collection root or is otherwise unsafe")]
    UnsafePath,
    #[error("not a regular file")]
    NotRegularFile,
    #[error("not found")]
    NotFound,
    #[error("already exists")]
    AlreadyExists,
    #[error("cross-device move: copy + delete instead")]
    CrossDevice,
    #[error("size limit exceeded")]
    LimitExceeded,
    #[error("I/O error: {0}")]
    Io(String),
}

/// Validate a raw relative path and split it into components.
///
/// Rejects empty paths, absolute paths, `.` / `..` segments, empty segments
/// (double slashes), and interior NUL bytes. There is no way to express an
/// escape: backends resolve these components descriptor-relative to the
/// collection root and never re-join attacker-controlled paths.
pub fn check_components(raw: &str) -> Result<Vec<&str>, FsError> {
    if raw.is_empty() || raw.starts_with('/') || raw.contains('\0') {
        return Err(FsError::UnsafePath);
    }
    let mut out = Vec::new();
    for comp in raw.split('/') {
        match comp {
            "" | "." | ".." => return Err(FsError::UnsafePath),
            c => out.push(c),
        }
    }
    if out.is_empty() {
        return Err(FsError::UnsafePath);
    }
    Ok(out)
}

/// An opened regular file. The fd was resolved descriptor-relative to the
/// collection root in a single syscall (Linux `openat2(RESOLVE_BENEATH)`),
/// so the handle cannot name anything outside the collection even if the
/// path was swapped concurrently.
#[derive(Debug)]
pub struct OpenedFile {
    file: std::fs::File,
    len: u64,
}

impl OpenedFile {
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Metadata of the already-opened fd (fstat, no new path lookup).
    /// The fd was resolved descriptor-relative to the collection root,
    /// so this cannot name anything outside the collection. The scanner
    /// rescue uses it when `stat` (O_PATH) is refused but `open_read`
    /// (RDONLY) succeeds, to build the same `FileMetadata` shape.
    pub fn metadata(&self) -> Result<FileMetadata, FsError> {
        let md = self
            .file
            .metadata()
            .map_err(|e| FsError::Io(e.to_string()))?;
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt as _;
            (md.dev(), md.ino())
        };
        #[cfg(not(unix))]
        let (dev, ino) = (0, 0);
        Ok(FileMetadata {
            len: md.len(),
            mtime_ns: mtime_ns_of(&md),
            is_regular_file: md.file_type().is_file(),
            dev,
            ino,
        })
    }

    /// Read the whole file, refusing above `max_bytes`.
    pub fn read_all_limited(&mut self, max_bytes: u64) -> Result<Vec<u8>, FsError> {
        use std::io::Read as _;
        let mut buf = Vec::new();
        let n = (&mut self.file)
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| FsError::Io(e.to_string()))?;
        if n as u64 > max_bytes {
            return Err(FsError::LimitExceeded);
        }
        Ok(buf)
    }
}

impl std::io::Read for OpenedFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl std::io::Seek for OpenedFile {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

pub trait SecureCollectionFs: Send + Sync {
    fn open_read(&self, relative: &RelativePath) -> Result<OpenedFile, FsError>;
    fn stat(&self, relative: &RelativePath) -> Result<FileMetadata, FsError>;
    /// Create a directory and all parents. Symlinked ancestors are rejected.
    fn create_dir_all(&self, dir: &RelativePath) -> Result<(), FsError>;
    /// Stream content into a temp file plus an atomic no-clobber rename.
    /// Temp files use a `.lgl-tmp-*.part` name the scanner ignores.
    /// Returns bytes written.
    fn write_stream(
        &self,
        relative: &RelativePath,
        src: &mut dyn std::io::Read,
    ) -> Result<u64, FsError>;
    /// Delete a file. Symlinks are refused unless following is enabled.
    fn remove_file(&self, relative: &RelativePath) -> Result<(), FsError>;
    /// Atomic rename within the collection (no-clobber). Cross-device
    /// links fail with `CrossDevice`; callers fall back to copy + delete.
    fn rename_within(&self, from: &RelativePath, to: &RelativePath) -> Result<(), FsError>;
}

fn mtime_ns_of(md: &std::fs::Metadata) -> i128 {
    match md.modified() {
        Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        },
        Err(_) => 0,
    }
}

#[cfg(not(target_os = "linux"))]
mod fs_fallback;
#[cfg(target_os = "linux")]
mod fs_linux;

#[cfg(not(target_os = "linux"))]
pub use fs_fallback::FallbackCollectionFs;
#[cfg(target_os = "linux")]
pub use fs_linux::RustixCollectionFs;

/// Open a collection root. The root itself must be a real directory
/// (never a symlink).
pub fn open_collection(
    root: &std::path::Path,
    follow_symlinks: bool,
) -> std::io::Result<Box<dyn SecureCollectionFs>> {
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(fs_linux::RustixCollectionFs::open(
            root,
            follow_symlinks,
        )?))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Box::new(fs_fallback::FallbackCollectionFs::open(
            root,
            follow_symlinks,
        )?))
    }
}

#[cfg(test)]
mod collfs_tests;
