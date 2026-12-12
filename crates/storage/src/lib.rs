//! SQLite repositories + embedded migrations.
//!
//! Every connection enforces `foreign_keys=ON`, WAL, and a busy timeout.
//! [`Db::open`] verifies FK enforcement and fails closed if it is off.

mod access;
mod book_read;
mod books;
mod collections;
mod db;
mod error;
mod exec;
mod exec_books;
mod exec_fields;
mod exec_files;
mod exec_files_io;
mod fields;
mod files;
mod fts;
mod helpers;
mod job_queue;
mod listings;
mod outbox;
mod relations;
mod rows;
mod rows2;
mod rows_book;
mod scan;
mod search;
mod search_facets;
mod shelf_books;
mod shelves;
mod sql_fragments;
#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod storage_tx_tests;
mod tx;
mod tx_books;
mod tx_fields;
mod tx_files;
mod tx_fill;
mod tx_merge;
mod tx_relations;
mod tx_split;
mod users;
mod visible_books;
mod visible_files;
mod visible_in_collection;
mod visible_subjects;

pub use db::Db;
pub use error::{StorageError, new_uuid};
pub use fts::fts_escape;
pub use helpers::{
    check_json_blob, progress_file_refs, provenance_with_merged_from, provenance_with_merged_into,
};
pub use rows::{
    CollectionRow, DuplicateFileRow, DuplicateGroup, FacetCount, MissingRow, SearchFacets,
    SearchRow, ShelfBookAdd, ShelfRow, ShelfWithCount, UserBookStateRow, VisibleBookFileRow,
    VisibleBookRow, VisibleCollection, VisibleCoverRow, VisibleDownloadRow,
};
pub use rows_book::{BookAssetRow, BookFileRow, BookRow, MergeResolved, ShelfBookRow};
pub use rows2::{
    FieldDefinitionRow, FieldValueRow, JobRow, MemberRow, OutboxRow, SearchHit, SessionRow,
    TokenRow, UserRow,
};
pub use tx::Tx;

pub(crate) use error::db_err;
