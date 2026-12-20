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
    #[error("scan already in progress")]
    LockHeld,
}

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
}

impl std::fmt::Debug for ScanOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanOptions")
            .field("deep", &self.deep)
            .field("ignore_patterns", &self.ignore_patterns)
            .field("cache_dir", &self.cache_dir)
            .field("parse_limits", &self.parse_limits)
            .field(
                "embedder",
                &self.embedder.as_ref().map(|e| e.model_name().to_string()),
            )
            .finish()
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
