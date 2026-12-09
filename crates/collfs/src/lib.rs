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
    /// Temp files use a `.libris-tmp-*.part` name the scanner ignores.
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

#[cfg(target_os = "linux")]
mod backend {
    use super::*;
    use rustix::fd::OwnedFd;
    use rustix::fs::{
        AtFlags, CWD, FileType, Mode, OFlags, RenameFlags, ResolveFlags, mkdirat, openat, openat2,
        renameat_with, statat, unlinkat,
    };
    use rustix::io::Errno;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn tmp_name() -> String {
        format!(
            ".libris-tmp-{}-{}.part",
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// Production backend: every open is one `openat2` syscall against the
    /// root fd with `RESOLVE_BENEATH` (plus `NO_SYMLINKS` unless following is
    /// enabled). No canonicalize-then-open anywhere on this path.
    pub struct RustixCollectionFs {
        root_fd: OwnedFd,
        follow_symlinks: bool,
    }

    impl std::fmt::Debug for RustixCollectionFs {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("RustixCollectionFs")
                .field("follow_symlinks", &self.follow_symlinks)
                .finish_non_exhaustive()
        }
    }

    impl RustixCollectionFs {
        pub fn open(collection_root: &Path, follow_symlinks: bool) -> std::io::Result<Self> {
            let root_fd = openat(
                CWD,
                collection_root,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )?;
            Ok(Self {
                root_fd,
                follow_symlinks,
            })
        }

        fn resolve_flags(&self) -> ResolveFlags {
            let mut r = ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS;
            if !self.follow_symlinks {
                r |= ResolveFlags::NO_SYMLINKS;
            }
            r
        }

        fn open_fd(&self, raw: &str, oflags: OFlags) -> Result<OwnedFd, FsError> {
            let _ = check_components(raw)?;
            openat2(
                &self.root_fd,
                Path::new(raw),
                oflags,
                Mode::empty(),
                self.resolve_flags(),
            )
            .map_err(map_err)
        }

        /// Resolve all but the last component to a directory fd, never
        /// following symlinks. The final name may not contain `/`.
        fn open_parent(&self, raw: &str) -> Result<(OwnedFd, String), FsError> {
            let comps = check_components(raw)?;
            let mut dir = openat(
                &self.root_fd,
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .map_err(map_err)?;
            for comp in &comps[..comps.len().saturating_sub(1)] {
                dir = openat(
                    &dir,
                    *comp,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )
                .map_err(map_err)?;
            }
            Ok((dir, comps[comps.len() - 1].to_string()))
        }
    }

    fn map_err(e: rustix::io::Errno) -> FsError {
        use rustix::io::Errno;
        match e {
            Errno::NOENT | Errno::NOTDIR => FsError::NotFound,
            Errno::LOOP | Errno::XDEV | Errno::NAMETOOLONG => FsError::UnsafePath,
            _ => FsError::Io(e.to_string()),
        }
    }

    fn finish_open(fd: OwnedFd) -> Result<OpenedFile, FsError> {
        let file = std::fs::File::from(fd);
        let md = file.metadata().map_err(|e| FsError::Io(e.to_string()))?;
        if !md.file_type().is_file() {
            return Err(FsError::NotRegularFile);
        }
        Ok(OpenedFile {
            len: md.len(),
            file,
        })
    }

    #[cfg(unix)]
    fn dev_ino(md: &std::fs::Metadata) -> (u64, u64) {
        use std::os::unix::fs::MetadataExt as _;
        (md.dev(), md.ino())
    }

    #[cfg(not(unix))]
    fn dev_ino(_md: &std::fs::Metadata) -> (u64, u64) {
        (0, 0)
    }

    impl SecureCollectionFs for RustixCollectionFs {
        fn open_read(&self, relative: &RelativePath) -> Result<OpenedFile, FsError> {
            // NONBLOCK: opening a FIFO for read would otherwise block until a
            // writer appears. It is a no-op for regular files (which is all
            // we ever return: finish_open rejects anything else), so this
            // only turns a hang into a fast NotRegularFile.
            let mut oflags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
            if !self.follow_symlinks {
                oflags |= OFlags::NOFOLLOW;
            }
            finish_open(self.open_fd(&relative.raw, oflags)?)
        }

        fn stat(&self, relative: &RelativePath) -> Result<FileMetadata, FsError> {
            let mut oflags = OFlags::PATH | OFlags::CLOEXEC;
            if !self.follow_symlinks {
                oflags |= OFlags::NOFOLLOW;
            }
            let fd = self.open_fd(&relative.raw, oflags)?;
            let file = std::fs::File::from(fd);
            let md = file.metadata().map_err(|e| FsError::Io(e.to_string()))?;
            if !md.file_type().is_file() {
                return Err(FsError::NotRegularFile);
            }
            let (dev, ino) = dev_ino(&md);
            Ok(FileMetadata {
                len: md.len(),
                mtime_ns: mtime_ns_of(&md),
                is_regular_file: true,
                dev,
                ino,
            })
        }

        fn create_dir_all(&self, dir: &RelativePath) -> Result<(), FsError> {
            let comps = check_components(&dir.raw)?;
            let mut parent = openat(
                &self.root_fd,
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .map_err(map_err)?;
            for comp in &comps {
                match mkdirat(&parent, *comp, Mode::from_bits_truncate(0o755)) {
                    Ok(()) => {}
                    Err(Errno::EXIST) => {}
                    Err(e) => return Err(map_err(e)),
                }
                parent = openat(
                    &parent,
                    *comp,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )
                .map_err(map_err)?;
            }
            Ok(())
        }

        fn write_stream(
            &self,
            relative: &RelativePath,
            src: &mut dyn std::io::Read,
        ) -> Result<u64, FsError> {
            let (parent, name) = self.open_parent(&relative.raw)?;
            let tmp = tmp_name();
            let fd = openat2(
                &parent,
                Path::new(&tmp),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::from_bits_truncate(0o644),
                self.resolve_flags(),
            )
            .map_err(map_err)?;
            let mut file = std::fs::File::from(fd);
            let mut buf = [0u8; 65536];
            let mut total: u64 = 0;
            loop {
                match src.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        use std::io::Write as _;
                        if let Err(e) = file.write_all(&buf[..n]) {
                            let _ = unlinkat(&parent, tmp.as_str(), AtFlags::empty());
                            return Err(FsError::Io(e.to_string()));
                        }
                        total = total.saturating_add(n as u64);
                    }
                    Err(e) => {
                        let _ = unlinkat(&parent, tmp.as_str(), AtFlags::empty());
                        return Err(FsError::Io(e.to_string()));
                    }
                }
            }
            if let Err(e) = file.sync_all() {
                let _ = unlinkat(&parent, tmp.as_str(), AtFlags::empty());
                return Err(FsError::Io(e.to_string()));
            }
            drop(file);
            match renameat_with(
                &parent,
                tmp.as_str(),
                &parent,
                name.as_str(),
                RenameFlags::NOREPLACE,
            ) {
                Ok(()) => Ok(total),
                Err(e) => {
                    let _ = unlinkat(&parent, tmp.as_str(), AtFlags::empty());
                    Err(match e {
                        Errno::EXIST => FsError::AlreadyExists,
                        _ => map_err(e),
                    })
                }
            }
        }

        fn remove_file(&self, relative: &RelativePath) -> Result<(), FsError> {
            let (parent, name) = self.open_parent(&relative.raw)?;
            if !self.follow_symlinks {
                let st =
                    statat(&parent, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(map_err)?;
                if FileType::from_raw_mode(st.st_mode) == FileType::Symlink {
                    return Err(FsError::UnsafePath);
                }
            }
            unlinkat(&parent, name.as_str(), AtFlags::empty()).map_err(|e| match e {
                Errno::NOENT => FsError::NotFound,
                _ => map_err(e),
            })
        }

        fn rename_within(&self, from: &RelativePath, to: &RelativePath) -> Result<(), FsError> {
            let (old_parent, old_name) = self.open_parent(&from.raw)?;
            let (new_parent, new_name) = self.open_parent(&to.raw)?;
            renameat_with(
                &old_parent,
                old_name.as_str(),
                &new_parent,
                new_name.as_str(),
                RenameFlags::NOREPLACE,
            )
            .map_err(|e| match e {
                Errno::NOENT | Errno::NOTDIR => FsError::NotFound,
                Errno::EXIST => FsError::AlreadyExists,
                Errno::XDEV => FsError::CrossDevice,
                Errno::LOOP | Errno::NAMETOOLONG => FsError::UnsafePath,
                _ => map_err(e),
            })
        }
    }
}

/// Non-Linux fallback for developer machines: component-wise checks under a
/// process-local lock, symlinks rejected (intermediate components always;
/// final component unless `follow_symlinks` and the target stays beneath the
/// root). Best effort only: production deployments run the Linux backend.
/// The trait shape is identical, so callers never branch.
#[cfg(not(target_os = "linux"))]
mod backend {
    use super::*;
    use std::path::{Path, PathBuf};

    pub struct FallbackCollectionFs {
        canonical_root: PathBuf,
        follow_symlinks: bool,
        lock: std::sync::Mutex<()>,
    }

    // PathBuf, bool and Mutex<()> are all Debug.
    impl std::fmt::Debug for FallbackCollectionFs {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("FallbackCollectionFs")
                .field("canonical_root", &self.canonical_root)
                .field("follow_symlinks", &self.follow_symlinks)
                .finish_non_exhaustive()
        }
    }

    impl FallbackCollectionFs {
        pub fn open(collection_root: &Path, follow_symlinks: bool) -> std::io::Result<Self> {
            let canonical_root = collection_root.canonicalize()?;
            if !canonical_root.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotADirectory,
                    "collection root is not a directory",
                ));
            }
            Ok(Self {
                canonical_root,
                follow_symlinks,
                lock: std::sync::Mutex::new(()),
            })
        }

        /// Join components under the canonical root, refusing symlinked
        /// intermediate components. Callers hold the lock.
        fn resolve_locked(&self, raw: &str) -> Result<PathBuf, FsError> {
            let comps = check_components(raw)?;
            let mut cur = self.canonical_root.clone();
            for comp in &comps[..comps.len().saturating_sub(1)] {
                cur.push(comp);
                let md = std::fs::symlink_metadata(&cur).map_err(|_| FsError::NotFound)?;
                if md.file_type().is_symlink() || !md.file_type().is_dir() {
                    return Err(FsError::UnsafePath);
                }
            }
            cur.push(comps[comps.len() - 1]);
            Ok(cur)
        }
    }

    impl SecureCollectionFs for FallbackCollectionFs {
        fn open_read(&self, relative: &RelativePath) -> Result<OpenedFile, FsError> {
            let _guard = self.lock.lock().map_err(|e| FsError::Io(e.to_string()))?;
            let comps = check_components(&relative.raw)?;
            let mut cur = self.canonical_root.clone();
            for comp in &comps[..comps.len().saturating_sub(1)] {
                cur.push(comp);
                let md = std::fs::symlink_metadata(&cur).map_err(|_| FsError::NotFound)?;
                if md.file_type().is_symlink() {
                    return Err(FsError::UnsafePath);
                }
                if !md.file_type().is_dir() {
                    return Err(FsError::NotFound);
                }
            }
            cur.push(comps[comps.len() - 1]);
            let md = std::fs::symlink_metadata(&cur).map_err(|_| FsError::NotFound)?;
            if md.file_type().is_symlink() {
                if !self.follow_symlinks {
                    return Err(FsError::UnsafePath);
                }
                let target = std::fs::canonicalize(&cur).map_err(|_| FsError::NotFound)?;
                if !target.starts_with(&self.canonical_root) {
                    return Err(FsError::UnsafePath);
                }
            }
            if !md.file_type().is_file() && !md.file_type().is_symlink() {
                // FIFOs, sockets, devices: reject before open, since opening
                // a FIFO for read would block. (Symlinks are handled above.)
                return Err(FsError::NotRegularFile);
            }
            let file = std::fs::File::open(&cur).map_err(|e| FsError::Io(e.to_string()))?;
            let md = file.metadata().map_err(|e| FsError::Io(e.to_string()))?;
            if !md.file_type().is_file() {
                return Err(FsError::NotRegularFile);
            }
            Ok(OpenedFile {
                len: md.len(),
                file,
            })
        }

        fn stat(&self, relative: &RelativePath) -> Result<FileMetadata, FsError> {
            let opened = self.open_read(relative)?;
            let md = opened
                .file
                .metadata()
                .map_err(|e| FsError::Io(e.to_string()))?;
            Ok(FileMetadata {
                len: md.len(),
                mtime_ns: mtime_ns_of(&md),
                is_regular_file: true,
                dev: 0,
                ino: 0,
            })
        }

        fn create_dir_all(&self, dir: &RelativePath) -> Result<(), FsError> {
            let _guard = self.lock.lock().map_err(|e| FsError::Io(e.to_string()))?;
            let cur = self.resolve_locked(&dir.raw)?;
            match std::fs::symlink_metadata(&cur) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(md) if md.file_type().is_dir() => return Ok(()),
                _ => return Err(FsError::UnsafePath),
            }
            std::fs::create_dir_all(&cur).map_err(|e| FsError::Io(e.to_string()))?;
            // Re-verify: no symlink was swapped in along the created path.
            let check = self.resolve_locked(&dir.raw)?;
            if std::fs::symlink_metadata(&check)
                .map(|m| m.file_type().is_dir())
                .unwrap_or(false)
            {
                Ok(())
            } else {
                Err(FsError::UnsafePath)
            }
        }

        fn tmp_path_locked(&self, parent: &std::path::Path) -> std::path::PathBuf {
            use std::sync::atomic::{AtomicU64, Ordering};
            static C: AtomicU64 = AtomicU64::new(0);
            parent.join(format!(
                ".libris-tmp-{}-{}.part",
                std::process::id(),
                C.fetch_add(1, Ordering::Relaxed)
            ))
        }

        fn write_stream(
            &self,
            relative: &RelativePath,
            src: &mut dyn std::io::Read,
        ) -> Result<u64, FsError> {
            use std::io::Write as _;
            let _guard = self.lock.lock().map_err(|e| FsError::Io(e.to_string()))?;
            let dest = self.resolve_locked(&relative.raw)?;
            if std::fs::symlink_metadata(&dest).is_ok() {
                return Err(FsError::AlreadyExists);
            }
            let parent = dest.parent().ok_or(FsError::UnsafePath)?.to_path_buf();
            std::fs::create_dir_all(&parent).map_err(|e| FsError::Io(e.to_string()))?;
            let tmp = self.tmp_path_locked(&parent);
            let mut total: u64 = 0;
            let result = (|| -> Result<u64, FsError> {
                let mut f = std::fs::File::create(&tmp).map_err(|e| FsError::Io(e.to_string()))?;
                let mut buf = [0u8; 65536];
                loop {
                    match src.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            f.write_all(&buf[..n])
                                .map_err(|e| FsError::Io(e.to_string()))?;
                            total = total.saturating_add(n as u64);
                        }
                        Err(e) => return Err(FsError::Io(e.to_string())),
                    }
                }
                f.sync_all().map_err(|e| FsError::Io(e.to_string()))?;
                drop(f);
                std::fs::rename(&tmp, &dest).map_err(|e| FsError::Io(e.to_string()))?;
                Ok(total)
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            result
        }

        fn remove_file(&self, relative: &RelativePath) -> Result<(), FsError> {
            let _guard = self.lock.lock().map_err(|e| FsError::Io(e.to_string()))?;
            let cur = self.resolve_locked(&relative.raw)?;
            let md = std::fs::symlink_metadata(&cur).map_err(|_| FsError::NotFound)?;
            if md.file_type().is_symlink() && !self.follow_symlinks {
                return Err(FsError::UnsafePath);
            }
            if !md.file_type().is_file() && !md.file_type().is_symlink() {
                return Err(FsError::NotRegularFile);
            }
            std::fs::remove_file(&cur).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => FsError::NotFound,
                _ => FsError::Io(e.to_string()),
            })
        }

        fn rename_within(&self, from: &RelativePath, to: &RelativePath) -> Result<(), FsError> {
            let _guard = self.lock.lock().map_err(|e| FsError::Io(e.to_string()))?;
            let src = self.resolve_locked(&from.raw)?;
            let dst = self.resolve_locked(&to.raw)?;
            if std::fs::symlink_metadata(&dst).is_ok() {
                return Err(FsError::AlreadyExists);
            }
            std::fs::rename(&src, &dst).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => FsError::NotFound,
                std::io::ErrorKind::AlreadyExists => FsError::AlreadyExists,
                _ => FsError::Io(e.to_string()),
            })
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub use backend::FallbackCollectionFs;
#[cfg(target_os = "linux")]
pub use backend::RustixCollectionFs;

/// Open a collection root. The root itself must be a real directory
/// (never a symlink).
pub fn open_collection(
    root: &std::path::Path,
    follow_symlinks: bool,
) -> std::io::Result<Box<dyn SecureCollectionFs>> {
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(backend::RustixCollectionFs::open(
            root,
            follow_symlinks,
        )?))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Box::new(backend::FallbackCollectionFs::open(
            root,
            follow_symlinks,
        )?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek as _, Write as _};

    fn testdir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn rel(raw: &str) -> RelativePath {
        RelativePath {
            raw: raw.to_string(),
            norm: raw.to_string(),
        }
    }

    fn write_file(dir: &std::path::Path, name: &str, content: &[u8]) {
        let mut f = std::fs::File::create(dir.join(name)).unwrap();
        f.write_all(content).unwrap();
    }

    #[test]
    fn traversal_is_rejected() {
        let dir = testdir();
        let fs = open_collection(dir.path(), false).unwrap();
        for bad in [
            "", "/", "/abs", "..", "../x", "a/../b", "a//b", ".", "a/./b", "a\0b",
        ] {
            assert!(fs.open_read(&rel(bad)).is_err(), "accepted {bad:?}");
            assert!(fs.stat(&rel(bad)).is_err(), "stat accepted {bad:?}");
        }
    }

    #[test]
    fn roundtrip_read_and_stat() {
        let dir = testdir();
        write_file(dir.path(), "book.epub", b"PK fake");
        let fs = open_collection(dir.path(), false).unwrap();
        let st = fs.stat(&rel("book.epub")).unwrap();
        assert_eq!(st.len, 7);
        assert!(st.is_regular_file);
        assert!(st.mtime_ns > 0);
        let mut opened = fs.open_read(&rel("book.epub")).unwrap();
        assert_eq!(opened.len(), 7);
        assert_eq!(opened.read_all_limited(1024).unwrap(), b"PK fake");
        opened.seek(std::io::SeekFrom::Start(0)).unwrap();
        assert!(matches!(
            opened.read_all_limited(2),
            Err(FsError::LimitExceeded)
        ));
    }

    #[test]
    fn missing_is_not_found() {
        let dir = testdir();
        let fs = open_collection(dir.path(), false).unwrap();
        assert!(matches!(
            fs.open_read(&rel("nope.epub")),
            Err(FsError::NotFound)
        ));
    }

    #[test]
    #[cfg(unix)]
    fn symlinks_rejected_by_default() {
        use std::os::unix::fs::symlink;
        let dir = testdir();
        write_file(dir.path(), "real.epub", b"data");
        symlink("real.epub", dir.path().join("inner.epub")).unwrap();
        symlink("/etc/hostname", dir.path().join("outer.epub")).unwrap();
        let fs = open_collection(dir.path(), false).unwrap();
        assert!(matches!(
            fs.open_read(&rel("inner.epub")),
            Err(FsError::UnsafePath) | Err(FsError::NotRegularFile)
        ));
        assert!(matches!(
            fs.open_read(&rel("outer.epub")),
            Err(FsError::UnsafePath) | Err(FsError::NotRegularFile)
        ));
    }

    #[test]
    #[cfg(unix)]
    fn symlink_follow_stays_beneath_root() {
        use std::os::unix::fs::symlink;
        let dir = testdir();
        write_file(dir.path(), "real.epub", b"data");
        symlink("real.epub", dir.path().join("inner.epub")).unwrap();
        symlink("/etc/hostname", dir.path().join("outer.epub")).unwrap();
        let fs = open_collection(dir.path(), true).unwrap();
        let mut opened = fs.open_read(&rel("inner.epub")).unwrap();
        assert_eq!(opened.read_all_limited(1024).unwrap(), b"data");
        assert!(matches!(
            fs.open_read(&rel("outer.epub")),
            Err(FsError::UnsafePath) | Err(FsError::NotRegularFile)
        ));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn fifo_is_rejected() {
        let dir = testdir();
        let mk = std::process::Command::new("mkfifo")
            .arg(dir.path().join("pipe.epub"))
            .status();
        let Ok(st) = mk else {
            eprintln!("mkfifo unavailable, skipping fifo test");
            return;
        };
        if !st.success() {
            eprintln!("mkfifo failed, skipping fifo test");
            return;
        }
        let fs = open_collection(dir.path(), false).unwrap();
        assert!(matches!(
            fs.open_read(&rel("pipe.epub")),
            Err(FsError::NotRegularFile)
        ));
    }

    fn write(fs: &dyn SecureCollectionFs, raw: &str, content: &[u8]) -> u64 {
        fs.write_stream(&rel(raw), &mut &content[..]).unwrap()
    }

    #[test]
    fn write_roundtrip_and_stat() {
        let dir = testdir();
        let fs = open_collection(dir.path(), false).unwrap();
        fs.create_dir_all(&rel("sub/dir")).unwrap();
        let n = write(&*fs, "sub/dir/book.epub", b"content-here");
        assert_eq!(n, 12);
        let st = fs.stat(&rel("sub/dir/book.epub")).unwrap();
        assert_eq!(st.len, 12);
        let mut opened = fs.open_read(&rel("sub/dir/book.epub")).unwrap();
        assert_eq!(opened.read_all_limited(1024).unwrap(), b"content-here");
    }

    #[test]
    fn write_is_no_clobber() {
        let dir = testdir();
        let fs = open_collection(dir.path(), false).unwrap();
        write(&*fs, "a.epub", b"first");
        let err = fs.write_stream(&rel("a.epub"), &mut &b"second"[..]);
        assert!(matches!(err, Err(FsError::AlreadyExists)));
        let mut opened = fs.open_read(&rel("a.epub")).unwrap();
        assert_eq!(opened.read_all_limited(1024).unwrap(), b"first");
    }

    struct FailRead;
    impl std::io::Read for FailRead {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(std::io::ErrorKind::Other, "boom"))
        }
    }

    #[test]
    fn write_failure_leaves_no_temp() {
        let dir = testdir();
        let fs = open_collection(dir.path(), false).unwrap();
        let err = fs.write_stream(&rel("x.epub"), &mut FailRead);
        assert!(err.is_err());
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    }

    #[test]
    fn remove_and_rename() {
        let dir = testdir();
        let fs = open_collection(dir.path(), false).unwrap();
        write(&*fs, "gone.epub", b"bye");
        fs.remove_file(&rel("gone.epub")).unwrap();
        assert!(matches!(fs.stat(&rel("gone.epub")), Err(FsError::NotFound)));
        assert!(matches!(
            fs.remove_file(&rel("gone.epub")),
            Err(FsError::NotFound)
        ));
        write(&*fs, "a.epub", b"data");
        write(&*fs, "b.epub", b"other");
        assert!(matches!(
            fs.rename_within(&rel("a.epub"), &rel("b.epub")),
            Err(FsError::AlreadyExists)
        ));
        fs.rename_within(&rel("a.epub"), &rel("c.epub")).unwrap();
        assert!(matches!(fs.stat(&rel("a.epub")), Err(FsError::NotFound)));
        let mut opened = fs.open_read(&rel("c.epub")).unwrap();
        assert_eq!(opened.read_all_limited(1024).unwrap(), b"data");
    }

    #[test]
    #[cfg(unix)]
    fn write_rejects_symlinked_ancestor() {
        use std::os::unix::fs::symlink;
        let dir = testdir();
        std::fs::create_dir_all(dir.path().join("real")).unwrap();
        symlink("real", dir.path().join("link")).unwrap();
        let fs = open_collection(dir.path(), false).unwrap();
        assert!(fs.create_dir_all(&rel("link/sub")).is_err());
    }
}
