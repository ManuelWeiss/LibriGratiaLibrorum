//! Scanner types (Phase 1 owns the walker). Phase 0: outcome + generation rules.
//!
//! Only a fully `Completed` scan may transition present -> missing.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScanOutcome {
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
}

/// Monotonic per-collection scan generation; only the latest valid generation
/// may mark files missing (guards overlapping/long network-mount scans).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ScanGeneration(pub u64);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_completed_marks_missing() {
        assert!(ScanOutcome::Completed.may_mark_missing());
        assert!(!ScanOutcome::CompletedWithWarnings.may_mark_missing());
        assert!(!ScanOutcome::Incomplete.may_mark_missing());
        assert!(!ScanOutcome::Aborted.may_mark_missing());
        assert!(!ScanOutcome::Failed.may_mark_missing());
    }
}
