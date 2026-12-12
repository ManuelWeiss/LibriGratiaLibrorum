//! Transactional lifecycle: merge (multi-table rewrite) + split
//! (files move, state follows file refs).
//!
//! One module: merge and split are the two plan-§11 book-lifecycle
//! operations sharing one transaction discipline (resolve first,
//! single commit). Kept together so the all-or-nothing rule and the
//! provenance stamps read in one place (~390 lines, justified: the
//! alternative is two fragments that only make sense together).

use crate::Tx;
use crate::db_err;
use crate::{
    BookAssetRow, BookFileRow, MergeResolved, StorageError, UserBookStateRow, new_uuid,
    progress_file_refs, provenance_with_merged_from, provenance_with_merged_into,
};

impl<'c> Tx<'c> {
    /// Execute a merge (plan section 11) inside this transaction.
    /// Unguarded: the server has already established visibility and
    /// write-on-every-affected-collection for every involved book
    /// (any failure is a generic `not_editable` before any write, so a
    /// rejected merge commits nothing). What runs here, atomically:
    /// survivor scalars/relations replaced with the server-resolved
    /// [`MergeResolved`], unioned locked fields, `field_values` copied,
    /// assets copied (survivor's own `(kind, variant)` wins), shelves
    /// unioned, per-user state moved for the server-picked
    /// most-recent winners (`user_state_winners`: `(user_id,
    /// donor_book_id)` — the donor row is re-pointed at the survivor
    /// after deleting the survivor's older row; losing rows stay on
    /// the hidden losers), every file of every loser re-pointed at the
    /// survivor, survivor provenance accumulating `merged_from`, and
    /// losers hidden + stamped `merged_into_uuid`.
    pub async fn merge_books(
        &mut self,
        survivor_id: i64,
        loser_ids: &[i64],
        loser_uuids: &[String],
        resolved: &MergeResolved,
        user_state_winners: &[(i64, i64)],
    ) -> Result<(), StorageError> {
        if loser_ids.is_empty() || loser_ids.len() != loser_uuids.len() {
            return Err(StorageError::InvalidInput(
                "merge needs at least one loser with a uuid".to_string(),
            ));
        }
        let survivor_uuid = self.get_book(survivor_id).await?.uuid;
        // Survivor metadata + locked-field union.
        self.patch_book_metadata(
            survivor_id,
            &resolved.title,
            &resolved.title_sort,
            resolved.series.as_deref(),
            resolved.series_index,
            resolved.publisher.as_deref(),
            resolved.pubdate.as_deref(),
            resolved.language.as_deref(),
            resolved.description.as_deref(),
            resolved.source_rating,
        )
        .await?;
        self.replace_book_authors(survivor_id, &resolved.authors)
            .await?;
        self.replace_book_tags(survivor_id, &resolved.tags).await?;
        self.replace_book_identifiers(survivor_id, &resolved.identifiers)
            .await?;
        sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
            .bind(&resolved.locked_json)
            .bind(survivor_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        // Custom field values follow the survivor (deduped by PK).
        for loser_id in loser_ids {
            sqlx::query(
                "INSERT OR IGNORE INTO field_values (book_id, field_id, value_json)
                 SELECT ?, field_id, value_json FROM field_values WHERE book_id = ?",
            )
            .bind(survivor_id)
            .bind(loser_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        // Assets: survivor's own (kind, variant) wins; losers fill gaps
        // in listed order (DO NOTHING on conflict).
        for loser_id in loser_ids {
            sqlx::query(
                "INSERT OR IGNORE INTO book_assets (book_id, kind, variant, path, source_file_id)
                 SELECT ?, kind, variant, path, source_file_id
                   FROM book_assets WHERE book_id = ?",
            )
            .bind(survivor_id)
            .bind(loser_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        // Shelves are unioned: every shelf that held a loser now holds
        // the survivor too (appended at the end; already-present is a
        // no-op). Loser rows are kept (the losers are hidden, so they
        // drop out of every visible shelf read; unhiding would restore
        // them — provenance, not deletion).
        for loser_id in loser_ids {
            let shelf_ids: Vec<i64> = sqlx::query_scalar(
                "SELECT shelf_id FROM shelf_books WHERE book_id = ? ORDER BY position",
            )
            .bind(loser_id)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(db_err)?;
            for shelf_id in shelf_ids {
                sqlx::query(
                    "INSERT OR IGNORE INTO shelf_books (shelf_id, book_id, position)
                     SELECT ?, ?, COALESCE((SELECT MAX(position) FROM shelf_books WHERE shelf_id = ?), -1) + 1",
                )
                .bind(shelf_id)
                .bind(survivor_id)
                .bind(shelf_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
            }
        }
        // Per-user state: most-recent-wins rows move to the survivor.
        for (user_id, donor_id) in user_state_winners {
            sqlx::query("DELETE FROM user_book_state WHERE user_id = ? AND book_id = ?")
                .bind(user_id)
                .bind(survivor_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
            sqlx::query("UPDATE user_book_state SET book_id = ? WHERE user_id = ? AND book_id = ?")
                .bind(survivor_id)
                .bind(user_id)
                .bind(donor_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        // Every file joins the survivor (collection_id unchanged).
        for loser_id in loser_ids {
            sqlx::query("UPDATE book_files SET book_id = ? WHERE book_id = ?")
                .bind(survivor_id)
                .bind(loser_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        // Provenance + hide losers.
        let prior = self.get_book(survivor_id).await?.provenance_json;
        let provenance = provenance_with_merged_from(&prior, loser_uuids);
        sqlx::query("UPDATE books SET provenance_json = ? WHERE id = ?")
            .bind(&provenance)
            .bind(survivor_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        for (loser_id, _uuid) in loser_ids.iter().zip(loser_uuids.iter()) {
            let loser_prior = self.get_book(*loser_id).await?.provenance_json;
            let loser_provenance = provenance_with_merged_into(&loser_prior, &survivor_uuid);
            sqlx::query(
                "UPDATE books SET hidden = 1, provenance_json = ?, updated_at = datetime('now')
                 WHERE id = ?",
            )
            .bind(&loser_provenance)
            .bind(loser_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }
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
