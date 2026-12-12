use super::import_apply::fill_book;
use super::load_data::load_calibre_data;
use super::locks::parse_locked;
use super::norms::{file_stem_lower, normalize_dir, parent_dir, table_exists};
use crate::{CalibreImportOptions, CalibreReport};
use lgl_storage::Db;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Import Calibre metadata into an already-scanned collection.
///
/// `opts.dry_run` runs the whole import inside a [`lgl_storage::Tx`] and
/// rolls it back instead of committing, so the report reflects what would be
/// written without writing anything.
pub async fn import_collection(
    db: &Db,
    collection_id: i64,
    calibre_db_path: &Path,
    opts: &CalibreImportOptions,
) -> anyhow::Result<CalibreReport> {
    db.get_collection(collection_id)
        .await
        .map_err(|e| anyhow::anyhow!("collection id {collection_id} not found: {e}"))?;
    if !calibre_db_path.exists() {
        anyhow::bail!("calibre database not found: {}", calibre_db_path.display());
    }
    if calibre_db_path.is_dir() {
        anyhow::bail!(
            "calibre database path is a directory: {}",
            calibre_db_path.display()
        );
    }
    // Read-only invariant: opened with read_only(true) (the sqlx equivalent of
    // a SQLite URI `mode=ro`) plus create_if_missing(false); only SELECT and
    // PRAGMA statements below ever touch this handle.
    let connect_opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(calibre_db_path)
        .read_only(true)
        .create_if_missing(false);
    let pool = sqlx::SqlitePool::connect_with(connect_opts)
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "failed to open calibre database read-only {}: {e}",
                calibre_db_path.display()
            )
        })?;
    let mut warnings: Vec<String> = Vec::new();
    let mut data = match (async {
        if !table_exists(&pool, "books").await? {
            anyhow::bail!("calibre database has no 'books' table");
        }
        load_calibre_data(&pool, &mut warnings).await
    })
    .await
    {
        Ok(d) => d,
        Err(e) => {
            pool.close().await;
            return Err(e);
        }
    };
    pool.close().await;

    let mut tx = db.transaction().await?;
    let files: Vec<lgl_storage::BookFileRow> = tx.list_files_by_collection(collection_id).await?;
    let mut by_dir: HashMap<String, Vec<lgl_storage::BookFileRow>> = HashMap::new();
    for f in files {
        if f.status != "present" {
            continue;
        }
        by_dir
            .entry(parent_dir(&f.rel_path_norm))
            .or_default()
            .push(f);
    }

    // Ensure custom field definitions once per column (inside the tx so a
    // dry run rolls them back too).
    for col in &mut data.customs {
        let config = serde_json::json!({
            "v": 1,
            "calibre_datatype": col.datatype_raw,
            "calibre_num": col.num,
        })
        .to_string();
        let field_id = tx
            .ensure_field_definition(
                &col.key,
                &col.label_display,
                &col.mapped_type,
                col.multi,
                "calibre",
                &config,
            )
            .await?;
        col.field_id = Some(field_id);
    }

    let mut report = CalibreReport {
        books_seen: data.books.len(),
        books_matched: 0,
        fields_filled: 0,
        books_skipped: 0,
        warnings,
    };

    for b in &data.books {
        let Some(raw_path) = b.path.as_deref().filter(|p| !p.trim().is_empty()) else {
            report
                .warnings
                .push(format!("calibre book {} has no path; skipped", b.id));
            continue;
        };
        let calibre_dir = normalize_dir(raw_path);
        let Some(candidates) = by_dir.get(&calibre_dir) else {
            report.warnings.push(format!(
                "calibre book {} path '{raw_path}' has no matching directory in collection {collection_id}; skipped",
                b.id
            ));
            continue;
        };
        let mut matched_files: Vec<&lgl_storage::BookFileRow> = candidates.iter().collect();
        if let Some(expected) = data.stems.get(&b.id)
            && !expected.is_empty()
        {
            let expected_set: HashSet<&String> = expected.iter().collect();
            matched_files.retain(|f| expected_set.contains(&file_stem_lower(&f.rel_path_norm)));
            if matched_files.is_empty() {
                report.warnings.push(format!(
                    "calibre book {} path '{raw_path}' has no files matching its data-table stems; skipped",
                    b.id
                ));
                continue;
            }
        }
        let mut book_ids: Vec<i64> = matched_files.iter().map(|f| f.book_id).collect();
        book_ids.sort_unstable();
        book_ids.dedup();
        let book_id = match book_ids.as_slice() {
            [single] => *single,
            [] => {
                report.warnings.push(format!(
                    "calibre book {} path '{raw_path}' matched no files; skipped",
                    b.id
                ));
                continue;
            }
            many => {
                report.warnings.push(format!(
                    "calibre book {} path '{raw_path}' is ambiguous (maps to books {many:?}); skipped without merging",
                    b.id
                ));
                continue;
            }
        };
        let book_row = tx.get_book(book_id).await?;
        let mut locked = match parse_locked(&book_row.metadata_locked_json) {
            Ok(s) => s,
            Err(e) => {
                report.warnings.push(format!(
                    "book {book_id} (calibre {}) has unknown metadata_locked_json shape ({e}); skipped",
                    b.id
                ));
                continue;
            }
        };
        if let Some(cal_lock_raw) = &b.locked_json {
            match parse_locked(cal_lock_raw) {
                Ok(s) => locked.extend(s),
                Err(e) => {
                    report.warnings.push(format!(
                        "calibre book {} has unknown metadata_locked_json shape ({e}); ignoring Calibre lock",
                        b.id
                    ));
                }
            }
        }
        fill_book(&mut tx, book_id, book_row, b, locked, &data, &mut report).await?;
    }

    report.books_skipped = report.books_seen.saturating_sub(report.books_matched);
    if opts.dry_run {
        drop(tx);
    } else {
        tx.outbox_emit(
            "calibre.imported",
            &format!(
                "{{\"collection_id\":{collection_id},\"matched\":{}}}",
                report.books_matched
            ),
        )
        .await?;
        tx.commit().await?;
    }
    Ok(report)
}
