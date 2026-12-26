//! Watched import folder (plan §12 item 5, optional, off by
//! default).
//!
//! `watched_dir` is a drop folder (never a collection root).
//! The poll loop finds stable new files — size + mtime identical
//! across two consecutive polls, so partial writes are never
//! imported — and runs each through the exact upload quarantine
//! path (`crate::upload_validate` + `crate::upload_import`):
//! copy into quarantine, sniff + parse with scanner limits,
//! hash dedupe, no-clobber copy into the uploads destination,
//! DB transaction.
//!
//! Safety rules: symlinks are never followed (enumeration uses
//! `symlink_metadata`; the copy opens via
//! `SecureCollectionFs` with `follow_symlinks=false`), non-regular
//! files (FIFO/socket/device) are rejected, hidden files and
//! scanner ignore patterns are skipped, and the source is kept
//! unless `watched_delete_on_import` is set (then only after a
//! successful import or a deduplicated skip — never after a
//! rejection). Files already present at startup are imported
//! once by the same 2-poll + hash-dedupe rule (a restart never
//! re-indexes the same bytes).
//!
//! Polling (not `notify`) is deliberate: the plan allows either,
//! and a poll loop has no watcher state, no fd leaks, and a
//! deterministic 2-poll stability rule that NFS/SMB cannot
//! surprise. The default interval is 60 s (the plan's 1-minute
//! poll); tests lower it via config. The task runs until the
//! process exits (no graceful shutdown, mirroring the scan
//! worker; an in-flight import is idempotent, so a restart
//! converges).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use lgl_collfs::{FsError, RelativePath};

pub(crate) struct WatchedConfig {
    pub watched_dir: PathBuf,
    pub data_dir: PathBuf,
    pub uploads_collection: Option<String>,
    pub delete_on_import: bool,
    pub poll_secs: u64,
    pub max_upload_bytes: u64,
    /// Write-path factory (Slice 5): watermarks named s3
    /// destinations need the store; the `()` form (feature off)
    /// keeps the local-only behavior.
    pub object_store_factory: crate::state::WriteFactory,
}

/// One observed stat: `(size, mtime_ns)` — the stability key.
type StatKey = (u64, i128);

/// Spawn the poll loop (called only from `main` when
/// `watched_dir` is set). Returns the handle; `None` when
/// disabled.
pub(crate) fn spawn_watched(
    db: lgl_storage::Db,
    cfg: WatchedConfig,
) -> Option<tokio::task::JoinHandle<()>> {
    if cfg.watched_dir.as_os_str().is_empty() {
        return None;
    }
    if !cfg.watched_dir.exists() {
        tracing::warn!(
            dir = %cfg.watched_dir.display(),
            "watched_dir missing at startup; polling anyway (create the dir or fix config)"
        );
    }
    tracing::info!(
        dir = %cfg.watched_dir.display(),
        poll_secs = cfg.poll_secs,
        delete_on_import = cfg.delete_on_import,
        "watched import enabled"
    );
    let handle = tokio::spawn(async move {
        let mut pending: HashMap<PathBuf, StatKey> = HashMap::new();
        let mut done: HashMap<PathBuf, StatKey> = HashMap::new();
        loop {
            poll_once(&db, &cfg, &mut pending, &mut done).await;
            tokio::time::sleep(std::time::Duration::from_secs(cfg.poll_secs.max(1))).await;
        }
    });
    Some(handle)
}

/// One poll: enumerate, stability-filter, import stable files.
pub(crate) async fn poll_once(
    db: &lgl_storage::Db,
    cfg: &WatchedConfig,
    pending: &mut HashMap<PathBuf, StatKey>,
    done: &mut HashMap<PathBuf, StatKey>,
) {
    // Resolve the destination once per batch (no per-file
    // lookup; a missing destination skips the whole batch).
    let Some(coll) =
        crate::upload_import::resolve_watched_collection(db, &cfg.uploads_collection).await
    else {
        tracing::warn!("watched import: no managed destination; skipping poll batch");
        // Files were not observed, so a later fixed config
        // still gets a 2-poll stability window.
        return;
    };
    let current = match enumerate_files(&cfg.watched_dir) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "watched import enumeration failed");
            return;
        }
    };
    let mut alive: HashSet<PathBuf> = HashSet::new();
    for path in current {
        // `enumerate_files` already rejected non-regular files
        // and symlinks; re-stat here is the stability key.
        let Some(key) = stat_key(&path) else { continue };
        alive.insert(path.clone());
        if done.get(&path) == Some(&key) {
            continue;
        }
        if pending.get(&path) == Some(&key) {
            // Stable across 2 polls: import exactly once at
            // this (size, mtime) version. The `done` record
            // (success, dedupe, or rejection alike) prevents
            // an infinite retry loop on a poison file; a later
            // rewrite changes the key and is re-evaluated.
            match import_watched_file(db, cfg, &coll, &path).await {
                WatchedOutcome::Imported { book_uuid, file_id } => {
                    tracing::info!(file = %path.display(), %book_uuid, file_id, "watched import complete");
                }
                WatchedOutcome::Deduplicated { book_uuid, file_id } => {
                    tracing::info!(file = %path.display(), %book_uuid, file_id, "watched import deduplicated");
                }
                WatchedOutcome::Rejected { reason } => {
                    tracing::warn!(file = %path.display(), %reason, "watched import rejected");
                }
            }
            done.insert(path.clone(), key);
            pending.remove(&path);
        } else {
            // First observation or the file grew/changed since
            // last poll: wait one more poll before trusting it.
            pending.insert(path, key);
        }
    }
    pending.retain(|p, _| alive.contains(p));
    done.retain(|p, _| alive.contains(p));
}

#[derive(Debug)]
pub(crate) enum WatchedOutcome {
    Imported { book_uuid: String, file_id: i64 },
    Deduplicated { book_uuid: String, file_id: i64 },
    Rejected { reason: String },
}

/// Import one watched source file via quarantine. Never follows
/// symlinks, never writes outside quarantine + destination.
pub(crate) async fn import_watched_file(
    db: &lgl_storage::Db,
    cfg: &WatchedConfig,
    coll: &lgl_storage::CollectionRow,
    source: &Path,
) -> WatchedOutcome {
    // Symlink + regular-file gate (enumeration checked already,
    // but the import re-checks so a symlink swapped in between
    // polls can never be followed — the open below is also
    // `SecureCollectionFs` with follow disabled).
    let sm = match std::fs::symlink_metadata(source) {
        Ok(m) => m,
        Err(e) => {
            return WatchedOutcome::Rejected {
                reason: format!("unstatable: {e}"),
            };
        }
    };
    if sm.file_type().is_symlink() {
        return WatchedOutcome::Rejected {
            reason: "symlink not followed".to_string(),
        };
    }
    if !sm.file_type().is_file() {
        return WatchedOutcome::Rejected {
            reason: "not a regular file".to_string(),
        };
    }
    let qdir = match crate::upload_validate::ensure_quarantine_dir(&cfg.data_dir) {
        Ok(d) => d,
        Err(e) => {
            return WatchedOutcome::Rejected {
                reason: format!("quarantine unavailable: {e}"),
            };
        }
    };
    let (qpath, mut qfile) = match crate::upload_validate::create_quarantine_file(&qdir) {
        Ok(v) => v,
        Err(e) => {
            return WatchedOutcome::Rejected {
                reason: format!("quarantine create failed: {e}"),
            };
        }
    };
    // Copy source → quarantine (descriptor-relative read, never
    // a path re-open). The source is keyed read-only; the
    // quarantine is the only writable target.
    let root = Path::new(&source).ancestors().nth(1).unwrap_or(source);
    let _ = root;
    let copy = copy_source_to_quarantine(source, &mut qfile, cfg.max_upload_bytes);
    let size = match copy {
        Ok(n) => n,
        Err(CopyError::TooLarge) => {
            let _ = std::fs::remove_file(&qpath);
            return WatchedOutcome::Rejected {
                reason: "exceeds max_upload_bytes".to_string(),
            };
        }
        Err(CopyError::Rejected(reason)) => {
            let _ = std::fs::remove_file(&qpath);
            return WatchedOutcome::Rejected { reason };
        }
    };
    {
        use std::io::Write as _;
        if let Err(e) = qfile.flush().and_then(|_| qfile.sync_all()) {
            let _ = std::fs::remove_file(&qpath);
            return WatchedOutcome::Rejected {
                reason: format!("quarantine sync failed: {e}"),
            };
        }
    }
    drop(qfile);
    if size == 0 {
        let _ = std::fs::remove_file(&qpath);
        return WatchedOutcome::Rejected {
            reason: "empty file".to_string(),
        };
    }
    let validated = match crate::upload_validate::validate_quarantine(
        &qpath,
        size,
        &lgl_formats::ParseLimits::default(),
    ) {
        Ok(v) => v,
        Err(crate::upload_validate::ValidateError::UnknownFormat) => {
            let _ = std::fs::remove_file(&qpath);
            return WatchedOutcome::Rejected {
                reason: "unknown format".to_string(),
            };
        }
        Err(crate::upload_validate::ValidateError::Invalid(reason)) => {
            let _ = std::fs::remove_file(&qpath);
            return WatchedOutcome::Rejected { reason };
        }
        Err(crate::upload_validate::ValidateError::Io(reason)) => {
            let _ = std::fs::remove_file(&qpath);
            return WatchedOutcome::Rejected { reason };
        }
    };
    let stem_name = source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = crate::upload_validate::sanitize_stem(Some(&stem_name), &validated.content_hash);
    let actor = crate::upload_import::ImportActor { user_id: None };
    let outcome = crate::upload_import::import_validated(
        db,
        &cfg.data_dir,
        coll,
        &validated,
        &stem,
        &actor,
        &cfg.object_store_factory,
    )
    .await;
    let _ = std::fs::remove_file(&qpath);
    match outcome {
        Ok(o) if o.deduplicated => {
            if cfg.delete_on_import {
                delete_source(source);
            }
            WatchedOutcome::Deduplicated {
                book_uuid: o.book_uuid,
                file_id: o.file_id,
            }
        }
        Ok(o) => {
            if cfg.delete_on_import {
                delete_source(source);
            }
            WatchedOutcome::Imported {
                book_uuid: o.book_uuid,
                file_id: o.file_id,
            }
        }
        Err(_) => WatchedOutcome::Rejected {
            reason: "import failed".to_string(),
        },
    }
}

enum CopyError {
    TooLarge,
    Rejected(String),
}

fn copy_source_to_quarantine(
    source: &Path,
    qfile: &mut std::fs::File,
    max_bytes: u64,
) -> Result<u64, CopyError> {
    // Open the source descriptor-relative to its parent dir via
    // `SecureCollectionFs` (follow disabled): a symlink, FIFO,
    // or any escape outside the watched dir is rejected by the
    // backend in one `openat2(RESOLVE_BENEATH)` call, so the
    // copy can never read outside the watched tree even under a
    // mid-poll symlink swap.
    let parent = source.parent().unwrap_or(Path::new(""));
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CopyError::Rejected("non-UTF8 file name".to_string()))?;
    let fs = lgl_collfs::open_collection(parent, false)
        .map_err(|_| CopyError::Rejected("watched parent unreadable".to_string()))?;
    let rel = RelativePath::new(name.to_string(), name.to_string());
    let mut opened = fs.open_read(&rel).map_err(|e| match e {
        FsError::NotFound => CopyError::Rejected("source vanished".to_string()),
        FsError::NotRegularFile => CopyError::Rejected("not a regular file".to_string()),
        FsError::UnsafePath => CopyError::Rejected("symlink escape rejected".to_string()),
        FsError::Io(reason) => CopyError::Rejected(format!("source read failed: {reason}")),
        FsError::AlreadyExists | FsError::CrossDevice | FsError::LimitExceeded => {
            CopyError::Rejected("source unreadable".to_string())
        }
    })?;
    // Stream with the size cap (same 64 KB discipline as
    // uploads; never buffers the whole file).
    let mut total: u64 = 0;
    let mut buf = vec![0u8; 65_536];
    {
        use std::io::{Read, Write};
        loop {
            let n = opened
                .read(&mut buf)
                .map_err(|e| CopyError::Rejected(format!("source read failed: {e}")))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > max_bytes {
                return Err(CopyError::TooLarge);
            }
            qfile
                .write_all(&buf[..n])
                .map_err(|e| CopyError::Rejected(format!("quarantine write failed: {e}")))?;
        }
        qfile
            .flush()
            .map_err(|e| CopyError::Rejected(format!("quarantine write failed: {e}")))?;
    }
    Ok(total)
}

fn delete_source(source: &Path) {
    // Only ever called after a verified import/dedupe, on a
    // path already proven to be a regular file (never a
    // symlink — `remove_file` on a symlink removes the link,
    // but such sources never reach this point).
    if let Err(e) = std::fs::remove_file(source) {
        tracing::warn!(file = %source.display(), error = %e, "watched delete-on-import failed");
    }
}

/// Recursively enumerate importable files under `root`
/// (regular files only, no symlinks, no follow, depth-capped at
/// the scanner's 32). Hidden names and scanner ignore patterns
/// are skipped; a file that vanishes mid-walk is skipped.
fn enumerate_files(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 32 {
            continue;
        }
        let entries = std::fs::read_dir(&dir)?;
        for entry in entries {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let sm = match std::fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if sm.file_type().is_symlink() {
                continue;
            }
            if sm.file_type().is_dir() {
                // Skip hidden dirs (defence in depth: also
                // keeps `.git`/cache trees out of the import).
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                stack.push((path, depth + 1));
                continue;
            }
            if !sm.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_ignored_name(&name) {
                continue;
            }
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

fn is_ignored_name(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    ["*.tmp", "*.part", "*.crdownload", "*.bak", "*.swp", "*.!ut"]
        .iter()
        .any(|p| {
            let pat = p.strip_prefix("*.").unwrap_or(p);
            lower.ends_with(pat)
        })
}

fn stat_key(path: &Path) -> Option<StatKey> {
    let md = std::fs::symlink_metadata(path).ok()?;
    if md.file_type().is_symlink() || !md.file_type().is_file() {
        return None;
    }
    let mtime_ns = match md.modified() {
        Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        },
        Err(_) => 0,
    };
    Some((md.len(), mtime_ns))
}
