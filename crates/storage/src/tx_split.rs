//! Transactional book split (files move, state follows file refs).

use crate::Tx;
use crate::db_err;
use crate::{
    BookAssetRow, BookFileRow, StorageError, UserBookStateRow, new_uuid, progress_file_refs,
};

impl<'c> Tx<'c> {
    /// Execute a split (plan section 11) inside this transaction.
    /// Unguarded: the server has already established visibility and
    /// write-on-every-affected-collection for the source book and that
    /// every named file is a `present` file of the source with at least
    /// one `present` file remaining. Re-validated here (fail closed):
    /// unknown/foreign/missing files or a split that would leave the
    /// source with no `present` file are [`StorageError::InvalidInput`]
    /// (callers answer the generic `not_editable`); only the listed
    /// `present` files move.
    ///
    /// The new book copies the source's scalars, locked fields,
    /// relations, and custom field values; assets whose
    /// `source_file_id` moves are transferred (assets with `NULL`
    /// provenance stay on the source); shelves do *not* move (the book
    /// the user shelved is the source); per-user state moves only when
    /// its `progress_json` names a moving file (`file_id`/`file_uuid`,
    /// see [`progress_file_refs`]) — the whole row (status + rating +
    /// progress) follows the file actually read, and rows with no file
    /// reference stay on the source.
    pub async fn split_book(
        &mut self,
        source_id: i64,
        file_ids: &[i64],
    ) -> Result<i64, StorageError> {
        // De-duplicate defensively: the server dedupes first, but a
        // duplicated id must not corrupt the remaining-file count.
        let mut file_ids: Vec<i64> = file_ids.to_vec();
        let mut seen = std::collections::HashSet::new();
        file_ids.retain(|id| seen.insert(*id));
        if file_ids.is_empty() {
            return Err(StorageError::InvalidInput(
                "split needs at least one file".to_string(),
            ));
        }
        let source = self.get_book(source_id).await?;
        // Re-validate the file partition: every listed file must be a
        // present file of the source, and the source must keep one.
        let all_files: Vec<BookFileRow> = sqlx::query_as::<_, BookFileRow>(
            "SELECT * FROM book_files WHERE book_id = ? ORDER BY id",
        )
        .bind(source_id)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_err)?;
        let present: Vec<&BookFileRow> =
            all_files.iter().filter(|f| f.status == "present").collect();
        if present.is_empty() {
            return Err(StorageError::InvalidInput(
                "source has no present files".to_string(),
            ));
        }
        for file_id in &file_ids {
            if !present.iter().any(|f| f.id == *file_id) {
                return Err(StorageError::InvalidInput(
                    "split file is not a present file of the source".to_string(),
                ));
            }
        }
        if (present.len() - file_ids.len()) < 1 {
            return Err(StorageError::InvalidInput(
                "split must leave at least one present file on the source".to_string(),
            ));
        }
        // New book: exact copy of the source scalars + locks, stamped
        // with split provenance.
        let new_uuid = new_uuid();
        let provenance = serde_json::json!({"v": 1, "split_from_uuid": source.uuid}).to_string();
        let new_id = sqlx::query(
            "INSERT INTO books (uuid, title, title_sort, series_id, series_index,
                                publisher_id, pubdate, language, description,
                                source_rating, hidden, metadata_locked_json, provenance_json)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
        )
        .bind(&new_uuid)
        .bind(&source.title)
        .bind(&source.title_sort)
        .bind(source.series_id)
        .bind(source.series_index)
        .bind(source.publisher_id)
        .bind(&source.pubdate)
        .bind(&source.language)
        .bind(&source.description)
        .bind(source.source_rating)
        .bind(&source.metadata_locked_json)
        .bind(&provenance)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?
        .last_insert_rowid();
        // Relations + custom fields are copied (not moved): both books
        // describe the same content, so both keep them.
        sqlx::query(
            "INSERT OR IGNORE INTO book_authors (book_id, author_id, position)
             SELECT ?, author_id, position FROM book_authors WHERE book_id = ?",
        )
        .bind(new_id)
        .bind(source_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "INSERT OR IGNORE INTO book_tags (book_id, tag_id)
             SELECT ?, tag_id FROM book_tags WHERE book_id = ?",
        )
        .bind(new_id)
        .bind(source_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "INSERT OR IGNORE INTO identifiers (book_id, scheme, value)
             SELECT ?, scheme, value FROM identifiers WHERE book_id = ?",
        )
        .bind(new_id)
        .bind(source_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "INSERT OR IGNORE INTO field_values (book_id, field_id, value_json)
             SELECT ?, field_id, value_json FROM field_values WHERE book_id = ?",
        )
        .bind(new_id)
        .bind(source_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        // Assets whose source file moves are transferred; the rest stay
        // (NULL provenance stays: never duplicate an unprovenanced
        // asset onto both books).
        let assets: Vec<BookAssetRow> = sqlx::query_as::<_, BookAssetRow>(
            "SELECT book_id, kind, variant, path, source_file_id
               FROM book_assets WHERE book_id = ?",
        )
        .bind(source_id)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_err)?;
        for asset in assets {
            let Some(src_file) = asset.source_file_id else {
                continue;
            };
            if !file_ids.contains(&src_file) {
                continue;
            }
            sqlx::query(
                "INSERT OR IGNORE INTO book_assets (book_id, kind, variant, path, source_file_id)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(new_id)
            .bind(&asset.kind)
            .bind(&asset.variant)
            .bind(&asset.path)
            .bind(src_file)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
            sqlx::query("DELETE FROM book_assets WHERE book_id = ? AND kind = ? AND variant = ?")
                .bind(source_id)
                .bind(&asset.kind)
                .bind(&asset.variant)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        // Move the listed files.
        for file_id in &file_ids {
            sqlx::query("UPDATE book_files SET book_id = ? WHERE id = ? AND book_id = ?")
                .bind(new_id)
                .bind(file_id)
                .bind(source_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        // Per-user state follows the file actually read: only rows whose
        // progress names a moving file (id or uuid) are re-pointed.
        let moving_ids: std::collections::HashSet<i64> = file_ids.iter().copied().collect();
        let moving_uuids: std::collections::HashSet<String> = all_files
            .iter()
            .filter(|f| moving_ids.contains(&f.id))
            .map(|f| f.uuid.clone())
            .collect();
        let states: Vec<UserBookStateRow> = sqlx::query_as::<_, UserBookStateRow>(
            "SELECT user_id, book_id, status, rating, progress_json, updated_at
               FROM user_book_state WHERE book_id = ?",
        )
        .bind(source_id)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_err)?;
        for state in states {
            let (file_id, file_uuid) = progress_file_refs(state.progress_json.as_deref());
            let follows = file_id.is_some_and(|id| moving_ids.contains(&id))
                || file_uuid.is_some_and(|u| moving_uuids.contains(&u));
            if follows {
                sqlx::query(
                    "UPDATE user_book_state SET book_id = ? WHERE user_id = ? AND book_id = ?",
                )
                .bind(new_id)
                .bind(state.user_id)
                .bind(source_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
            }
        }
        // Shelves intentionally untouched: the shelved book is the
        // source (the book the user interacted with).
        Ok(new_id)
    }
}
