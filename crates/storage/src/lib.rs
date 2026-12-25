//! SQLite repositories + embedded migrations.
//!
//! Every connection enforces `foreign_keys=ON`, WAL, and a busy timeout.
//! [`Db::open`] verifies FK enforcement and fails closed if it is off.

mod access;
mod books;
mod collections;
mod db;
mod error;
mod exec;
mod exec_books;
mod exec_files;
mod fields;
mod files;
mod fts;
mod fulltext;
mod helpers;
mod job_queue;
mod listings;
mod outbox;
mod relations;
mod rows;
mod scan;
mod search;
mod shelf_books;
mod shelves;
mod sql_fragments;
#[cfg(test)]
mod storage_fulltext_tests;
#[cfg(test)]
mod storage_s3_tests;
#[cfg(test)]
mod storage_suggestions_tests;
#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod storage_tx_tests;
mod suggestions;
mod text_search;
mod tx;
mod tx_books;
mod tx_files;
mod tx_lifecycle;
mod tx_move;
mod tx_shelf;
mod users;
mod vectors;
#[cfg(test)]
mod vectors_tests;
mod visible;

pub use collections::{
    validate_s3_bucket, validate_s3_endpoint, validate_s3_prefix, validate_s3_region,
};
pub use db::Db;
pub use error::{StorageError, new_uuid};
pub use fts::fts_escape;
pub use helpers::{
    ProgressData, check_json_blob, parse_progress, progress_file_refs, progress_to_json,
    provenance_with_merged_from, provenance_with_merged_into, transferred_from_with,
};
pub use rows::{
    AuthorRef, BookAssetRow, BookFileRow, BookRow, ChunkIndexState, CollectionRow,
    DuplicateFileRow, DuplicateGroup, FacetCount, FieldDefinitionRow, FieldValueRow, FileCopy,
    FileJoin, FileMove, JobRow, MemberRow, MergeResolved, MissingRow, OutboxRow, ReadingRow,
    SearchFacets, SearchHit, SearchRow, SessionRow, ShelfBookAdd, ShelfBookRow, ShelfRow,
    ShelfWithCount, SuggestionGroup, SuggestionRow, TextChunk, TextHit, TextSearchHit,
    TextSearchMode, TokenRow, TransferredMark, UserBookStateRow, UserRow, VisibleBookFileRow,
    VisibleBookRow, VisibleCollection, VisibleCoverRow, VisibleDownloadRow,
};
pub use scan::ScanLockState;
pub use suggestions::{IDENTIFIER_SCORE, TITLE_AUTHOR_SCORE};
pub use text_search::{RRF_K, RRF_TOP};
pub use tx::Tx;

pub(crate) use error::db_err;
