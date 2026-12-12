//! Shared CLI test helpers.

use lgl_storage::Db;
use std::path::PathBuf;

pub(crate) async fn test_db() -> (tempfile::TempDir, Db, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("db.sqlite")).await.unwrap();
    let data_dir = dir.path().to_path_buf();
    (dir, db, data_dir)
}
