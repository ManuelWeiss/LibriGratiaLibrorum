//! Storage crate (Phase 1+ owns the schema). Phase 0: connection contracts.
//!
//! Normative for every future SQLite connection:
//! `PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; busy_timeout=5000;`

/// Pragmas every pooled connection MUST set (a Phase 1 test asserts this).
pub const REQUIRED_PRAGMAS: &[&str] = &[
    "PRAGMA foreign_keys = ON",
    "PRAGMA journal_mode = WAL",
    "PRAGMA busy_timeout = 5000",
];

/// Migration ledger placeholder; real `sqlx::migrate!` wiring lands in Phase 1.
pub const PLANNED_MIGRATIONS: &[&str] = &["0001_initial_schema"];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn foreign_keys_pragma_is_mandatory() {
        assert!(REQUIRED_PRAGMAS.iter().any(|p| p.contains("foreign_keys")));
    }
}
