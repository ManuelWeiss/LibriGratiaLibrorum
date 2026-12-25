use lgl_collfs::FsError;
use lgl_embed::EmbeddingProvider;
use lgl_formats::ParseLimits;
use lgl_storage::StorageError;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ScanOutcome {
    #[default]
    Completed,
    CompletedWithWarnings,
    Incomplete,
    Aborted,
    Failed,
}

impl ScanOutcome {
    pub fn may_mark_missing(self) -> bool {
        matches!(self, ScanOutcome::Completed)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ScanOutcome::Completed => "Completed",
            ScanOutcome::CompletedWithWarnings => "CompletedWithWarnings",
            ScanOutcome::Incomplete => "Incomplete",
            ScanOutcome::Aborted => "Aborted",
            ScanOutcome::Failed => "Failed",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    #[error("filesystem: {0}")]
    Fs(#[from] FsError),
    #[error("I/O: {0}")]
    Io(String),
    #[error("{0}; re-run with 'lgl scan --force' to break the lock or wait for it to expire")]
    LockHeld(String),
}

/// Phase of a scan at the moment a [`ScanProgress`] is emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScanPhase {
    /// Filesystem walk finished; the total candidate count just became
    /// known (`done = 0`, `total = candidates.len()`).
    Walk,
    /// Per-candidate processing loop (`done` = index, `total` =
    /// `candidates.len()`, `current` = relative path of the candidate).
    Scan,
    /// Full-text indexing of present EPUBs (`done` = index, `total` =
    /// present-EPUB rows, `current` = relative path).
    Index,
    /// Successful `run_scan` finished (`done = total = candidates.len()`).
    Done,
}

impl ScanPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            ScanPhase::Walk => "walk",
            ScanPhase::Scan => "scan",
            ScanPhase::Index => "index",
            ScanPhase::Done => "done",
        }
    }
}

impl std::fmt::Display for ScanPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One progress event from a scan. `current` is a relative path only —
/// never file contents, book text, secrets, or hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanProgress {
    pub phase: ScanPhase,
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
}

/// Throttle step for progress reporters: print at most ~100 lines per
/// phase. Returns `max(1, total / 100)` so small libraries print every
/// update and large ones print roughly every 1%.
pub fn scan_progress_step(total: usize) -> usize {
    (total / 100).max(1)
}

/// S3 scan store (ADR-0004 D2-A, `s3` feature only): the
/// [`lgl_s3::ObjectStore`] the S3 scan path enumerates and reads
/// through. `None` (default) reproduces the S3-absent behaviour
/// exactly: an s3 collection aborts (nothing marked missing).
/// The caller builds it from config + row overrides (CLI `lgl
/// scan` mirrors the server factory via [`lgl_s3::StoreConfig`]
/// + [`lgl_s3::CollectionOverrides`]).
#[cfg(feature = "s3")]
pub type S3Store = Arc<dyn lgl_s3::ObjectStore>;

#[derive(Clone)]
pub struct ScanOptions {
    pub deep: bool,
    pub ignore_patterns: Vec<String>,
    pub cache_dir: PathBuf,
    pub parse_limits: ParseLimits,
    /// Optional embedding provider (Phase B). `None` reproduces Phase A
    /// exactly: text chunks only, no vectors, no embedding work. `Some`
    /// embeds every newly-indexed chunk (Documents) in the SAME
    /// transaction as the chunks; identity drift re-embeds.
    pub embedder: Option<Arc<dyn EmbeddingProvider>>,
    /// Optional progress callback. `None` (default) reproduces the
    /// pre-progress behaviour exactly: the scanner never invokes it.
    /// `current` paths carried to the callback are relative paths only.
    pub progress: Option<Arc<dyn Fn(ScanProgress) + Send + Sync>>,
    /// S3 scan store (`s3` feature only, see [`S3Store`]): required
    /// for s3 collections. Local scans ignore it.
    #[cfg(feature = "s3")]
    pub s3_store: Option<S3Store>,
}

impl std::fmt::Debug for ScanOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("ScanOptions");
        d.field("deep", &self.deep)
            .field("ignore_patterns", &self.ignore_patterns)
            .field("cache_dir", &self.cache_dir)
            .field("parse_limits", &self.parse_limits)
            .field(
                "embedder",
                &self.embedder.as_ref().map(|e| e.model_name().to_string()),
            )
            .field("progress", &self.progress.as_ref().map(|_| "<fn>"));
        #[cfg(feature = "s3")]
        d.field("s3_store", &self.s3_store.as_ref().map(|_| "<store>"));
        d.finish()
    }
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            deep: false,
            ignore_patterns: vec![
                "*.tmp".to_string(),
                "*.part".to_string(),
                "*.crdownload".to_string(),
                "*.bak".to_string(),
                "*.swp".to_string(),
                "*.!ut".to_string(),
            ],
            cache_dir: PathBuf::from("./data/cache"),
            parse_limits: ParseLimits::default(),
            embedder: None,
            progress: None,
            #[cfg(feature = "s3")]
            s3_store: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanReport {
    pub collection: String,
    pub outcome: ScanOutcome,
    pub generation: i64,
    pub added: usize,
    pub updated: usize,
    pub moved: usize,
    pub restored: usize,
    pub missing: usize,
    pub warnings: Vec<String>,
}

/// Maximum real warning entries kept in `ScanReport::warnings`
/// (fuzz-leftovers S5). Beyond this a single summary entry is kept.
pub const MAX_SCAN_WARNINGS: usize = 50;

/// Collapse `rep.warnings` to at most `MAX_SCAN_WARNINGS` real entries
/// plus one summary entry `… and N more` (ellipsis, space, `and`, count,
/// `more`) where N is the number of dropped warnings. Final vector length
/// is therefore at most 51. Called before a report leaves the scan.
pub fn cap_scan_warnings(rep: &mut ScanReport) {
    if rep.warnings.len() > MAX_SCAN_WARNINGS {
        let overflow = rep.warnings.len() - MAX_SCAN_WARNINGS;
        rep.warnings.truncate(MAX_SCAN_WARNINGS);
        rep.warnings.push(format!("… and {overflow} more"));
    }
}
