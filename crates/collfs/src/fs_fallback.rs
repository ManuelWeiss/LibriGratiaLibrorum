//! Non-Linux fallback for developer machines: component-wise checks under a
//! process-local lock, symlinks rejected (intermediate components always;
//! final component unless `follow_symlinks` and the target stays beneath the
//! root). Best effort only: production deployments run the Linux backend.
//! The trait shape is identical, so callers never branch.

use crate::{
    FileMetadata, FsError, OpenedFile, RelativePath, SecureCollectionFs, check_components,
    mtime_ns_of,
};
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
        // Mirror the Linux backend (fuzz-leftovers S3): open O_RDONLY|
        // O_CLOEXEC|O_NONBLOCK so a FIFO swapped in after the pre-check
        // cannot block, then fstat the opened fd and reject anything that
        // is not a regular file. The pre-check alone is TOCTOU-vulnerable;
        // NONBLOCK turns a hang into a fast `NotRegularFile`, and the
        // post-open check is the enforcement. Dev-only path (non-Linux).
        #[cfg(unix)]
        let file = {
            let mut oflags = rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NONBLOCK;
            if !self.follow_symlinks {
                oflags |= rustix::fs::OFlags::NOFOLLOW;
            }
            let fd = rustix::fs::open(&cur, oflags, rustix::fs::Mode::empty()).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    FsError::NotFound
                } else {
                    FsError::Io(e.to_string())
                }
            })?;
            std::fs::File::from(fd)
        };
        #[cfg(not(unix))]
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
            ".lgl-tmp-{}-{}.part",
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
