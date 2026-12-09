//! Job queue types (Phase 2 owns persistence). Phase 0: states and idempotency.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Dead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    ScanCollection,
    ExtractFile,
    HashFile,
    MakeThumbnails,
    Reindex,
    FetchMetadata,
    PurgeMissing,
    MoveFiles,
}

/// Idempotency key: unique per (kind, target). Retries reuse it; double
/// execution is prevented by the lease claim in Phase 2.
pub fn idempotency_key(kind: JobKind, target: &str) -> String {
    format!(
        "{}:{target}",
        serde_json::to_string(&kind).unwrap().trim_matches('"')
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idempotency_key_stable() {
        assert_eq!(
            idempotency_key(JobKind::ScanCollection, "c1"),
            "scan_collection:c1"
        );
    }
}
