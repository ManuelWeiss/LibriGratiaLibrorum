//! Notify-based collection watcher plus scheduled rescans.
//!
//! This module only *triggers* [`scan_collection`]; the scanner remains the
//! single owner of every on-disk decision (which extensions to parse, when a
//! file is complete, when to mark files missing). A watcher batch therefore
//! carries no file semantics: any event that is not ignored below causes one
//! full, generation-guarded scan of the collection.
//!
//! Two mechanisms keep a scanned collection fresh:
//! 1. `notify-debouncer-mini` events on the collection root, debounced by
//!    `WatchOptions.settle_secs`. `DebouncedEventBatch::Rescan` (events the
//!    backend missed) scans unconditionally; `Events` batches are filtered
//!    by [`should_rescan`] first. Paths handed to [`should_rescan`] are made
//!    relative to the collection root, so hidden components *above* the root
//!    (for example a `.tmp` parent under `/tmp`) never poison the filter.
//! 2. An optional `tokio::time::interval` tick that scans every
//!    `WatchOptions.rescan_every_hours` hours (a filesystem safety net for
//!    backends where notify cannot see every change).
//!
//! Accepted behaviour: a file caught mid-copy can scan as `Incomplete`,
//! `CompletedWithWarnings` or `Failed`. Nothing is marked missing unless a
//! scan reports `Completed`, so the next event (or the next scheduled tick)
//! heals the file. No size-stability wait is added; the settle debounce is
//! the stabilisation mechanism.
//!
//! Readonly collections are watched exactly like managed ones: watching
//! never writes into the tree, and `scan_collection` only marks files
//! missing on a `Completed` outcome, so no special-casing is needed.
//!
//! Logs go through `eprintln` (no tracing dependency in this crate).
//! Log lines never contain file contents.
#[path = "watch_sched.rs"]
mod sched;
#[path = "watch_run_tests.rs"]
#[cfg(test)]
mod watch_run_tests;
#[path = "watch_tests.rs"]
#[cfg(test)]
mod watch_tests;

use super::{ScanOptions, ScanReport, scan_collection};
use lgl_storage::Db;
use std::path::{Path, PathBuf};

/// Watcher configuration.
#[derive(Debug, Clone)]
pub struct WatchOptions {
    /// Debounce/settle delay before a batch of filesystem events is acted on.
    pub settle_secs: u64,
    /// Optional periodic full rescan interval, in hours. `None` disables it
    /// (`Some(0)` passed to [`Watcher::run`] is treated the same way).
    pub rescan_every_hours: Option<u64>,
    /// Scanner cover cache directory; events inside it are ignored. Callers
    /// should use the same path form as the watched events (matching
    /// absolute/relative, rooted/relative) for the prefix to compare.
    pub cache_dir: PathBuf,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            settle_secs: 5,
            rescan_every_hours: None,
            cache_dir: PathBuf::from("./data/cache"),
        }
    }
}

/// Pure event-path filter: does any path in `paths` warrant a rescan?
///
/// Ignored (return `false` for the path, never trigger a scan alone):
/// - paths under `cache_dir` (the path itself included; an empty
///   `cache_dir` ignores nothing),
/// - paths with any component starting with `.` (hidden files/dirs),
/// - temp/partial leaf names: `*.part`, `*.tmp`, `*.lgl-tmp-*`
///   (case-insensitive).
///
/// Everything else triggers a rescan, whatever the extension or event kind:
/// the scanner, not the watcher, decides what is a book. An empty batch
/// rescans nothing. Relative and absolute paths are handled by plain
/// component-wise comparison; `Watcher::run` passes root-relative paths.
pub fn should_rescan(paths: &[PathBuf], cache_dir: &Path) -> bool {
    paths.iter().any(|p| path_triggers(p, cache_dir))
}

fn path_triggers(path: &Path, cache_dir: &Path) -> bool {
    if !cache_dir.as_os_str().is_empty() && path.starts_with(cache_dir) {
        return false;
    }
    if path.components().any(|c| match c {
        std::path::Component::Normal(os) => os.to_string_lossy().starts_with('.'),
        _ => false,
    }) {
        return false;
    }
    let name = match path.file_name().map(|n| n.to_string_lossy().to_lowercase()) {
        Some(n) => n,
        None => return true,
    };
    !(name.ends_with(".part") || name.ends_with(".tmp") || name.contains(".lgl-tmp-"))
}

/// Run one non-deep [`scan_collection`] for `collection`.
///
/// Both the watcher and the scheduled rescan funnel through this so a batch
/// is never "clever": the scan is generation-guarded and idempotent, and
/// transient failures (e.g. lock contention with a concurrent scan) surface
/// as `Err` for the caller to log and tolerate.
pub async fn handle_stable_batch(
    db: &Db,
    collection: &str,
    cache_dir: &Path,
) -> anyhow::Result<ScanReport> {
    // Fail fast (and with collection-scoped context) on an unknown name;
    // scan_collection re-resolves it internally before scanning.
    let _ = db.get_collection_by_name(collection).await?;
    let opts = ScanOptions {
        deep: false,
        cache_dir: cache_dir.to_path_buf(),
        ..Default::default()
    };
    Ok(scan_collection(db, collection, &opts).await?)
}

/// Stateless collection watcher. See the module docs for the two
/// freshness mechanisms and the accepted mid-copy behaviour.
#[derive(Debug)]
pub struct Watcher;

/// One debounced delivery from `notify-debouncer-mini`.
enum Batch {
    /// Filesystem events whose paths should be filtered before scanning.
    Paths(Vec<PathBuf>),
    /// The backend missed events; scan without path filtering.
    Rescan,
}
