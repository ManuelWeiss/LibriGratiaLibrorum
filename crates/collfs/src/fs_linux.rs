//! Linux backend: one `openat2(RESOLVE_BENEATH)` syscall per open against
//! the collection-root fd. No canonicalize-then-open anywhere on this path.
//!
//! The struct + fd helpers come first; the `SecureCollectionFs`
//! implementation follows. (Split read/write pieces were merged back:
//! they are one backend, one module.)

use crate::{
    FileMetadata, FsError, OpenedFile, RelativePath, SecureCollectionFs, check_components,
    mtime_ns_of,
};
use rustix::fd::OwnedFd;
use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, RenameFlags, ResolveFlags, mkdirat, openat, openat2,
    renameat_with, statat, unlinkat,
};
use rustix::io::Errno;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn tmp_name() -> String {
    format!(
        ".lgl-tmp-{}-{}.part",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Production backend: every open is one `openat2` syscall against the
/// root fd with `RESOLVE_BENEATH` (plus `NO_SYMLINKS` unless following is
/// enabled). No canonicalize-then-open anywhere on this path.
pub struct RustixCollectionFs {
    pub(crate) root_fd: OwnedFd,
    pub(crate) follow_symlinks: bool,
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

    pub(crate) fn resolve_flags(&self) -> ResolveFlags {
        let mut r = ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS;
        if !self.follow_symlinks {
            r |= ResolveFlags::NO_SYMLINKS;
        }
        r
    }

    pub(crate) fn open_fd(&self, raw: &str, oflags: OFlags) -> Result<OwnedFd, FsError> {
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
    pub(crate) fn open_parent(&self, raw: &str) -> Result<(OwnedFd, String), FsError> {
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

pub(crate) fn map_err(e: rustix::io::Errno) -> FsError {
    match e {
        Errno::NOENT | Errno::NOTDIR => FsError::NotFound,
        Errno::LOOP | Errno::XDEV | Errno::NAMETOOLONG => FsError::UnsafePath,
        _ => FsError::Io(e.to_string()),
    }
}

pub(crate) fn finish_open(fd: OwnedFd) -> Result<OpenedFile, FsError> {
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
pub(crate) fn dev_ino(md: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt as _;
    (md.dev(), md.ino())
}

#[cfg(not(unix))]
pub(crate) fn dev_ino(_md: &std::fs::Metadata) -> (u64, u64) {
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
            let st = statat(&parent, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(map_err)?;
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
