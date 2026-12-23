//! Collection scanner: walk, diff, move detection, grouping, commit.
//!
//! Only a fully `Completed` scan may transition present -> missing.
//! Crash recovery is by idempotent re-scan: every committed row is atomic,
//! so a re-run converges without losing book identity.

mod books;
mod classify;
mod discover;
mod fingerprint;
mod parse;
mod scan;
mod scan_commit;
#[cfg(test)]
mod scan_fulltext_tests;
#[cfg(test)]
mod scan_state_tests;
#[cfg(test)]
mod scanner_hostile_tests;
#[cfg(test)]
mod scanner_tests;
mod types;
pub mod watch;

pub use fingerprint::{fingerprint, full_hash};
pub use lgl_storage::CollectionRow;
pub use scan::scan_collection;
pub use types::{
    ScanError, ScanOptions, ScanOutcome, ScanPhase, ScanProgress, ScanReport, scan_progress_step,
};
