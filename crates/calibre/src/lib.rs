//! Read-only Calibre importer.
//!
//! Reads an existing Calibre library's `metadata.db` strictly read-only and
//! fills empty fields of already-scanned books. Never writes into the Calibre
//! library: the Calibre handle is opened with `read_only(true)` (SQLite
//! equivalent of URI `mode=ro`) and only `SELECT` / `PRAGMA` statements are
//! issued against it.
//!
//! Mapping is fill-empty-only and locked-field aware. Schema surprises in the
//! Calibre database (missing optional tables/columns, unknown custom
//! datatypes, out-of-range values) are reported in [`CalibreReport::warnings`]
//! rather than changing our schema.

#[derive(Debug, Clone, Default)]
pub struct CalibreImportOptions {
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CalibreReport {
    pub books_seen: usize,
    pub books_matched: usize,
    pub fields_filled: usize,
    pub books_skipped: usize,
    pub warnings: Vec<String>,
}

mod import;
mod import_apply;
mod load;
mod load_custom;
mod load_data;
mod locks;
mod norms;

pub use import::import_collection;
pub use locks::{is_locked_field, locked_field_names};

#[cfg(test)]
mod calibre_hostile_tests;
#[cfg(test)]
mod calibre_import_tests;
#[cfg(test)]
mod calibre_tests;
