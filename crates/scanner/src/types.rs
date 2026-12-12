use lgl_collfs::FsError;
use lgl_formats::ParseLimits;
use lgl_storage::StorageError;
use std::path::PathBuf;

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

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub deep: bool,
    pub ignore_patterns: Vec<String>,
    pub cache_dir: PathBuf,
    pub parse_limits: ParseLimits,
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
