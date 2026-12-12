//! Transactional book merge (atomic multi-table rewrite).

use crate::Tx;
use crate::db_err;
use crate::{
    MergeResolved, StorageError, provenance_with_merged_from, provenance_with_merged_into,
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
}
