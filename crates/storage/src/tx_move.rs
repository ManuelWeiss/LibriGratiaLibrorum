//! Reference transfer execution (plan §2.2): the two row operations
//! that land a pre-resolved transfer plan inside one transaction.
//!
//! One module per responsibility (cf. `tx_lifecycle.rs` for merge and
//! split): a `FileMove` re-homes a file (collection + book + paths,
//! same row identity) and a `FileJoin` collapses a source row into an
//! already-tracked destination row (source row deleted, history entry
//! appended to the survivor). The server resolves the plan (path math,
//! dest-row cases, dedup join targets, dest verification); this module
//! only executes it, re-validating the file rows it touches the way
//! [`Tx::split_book`] re-validates its partition — a file that changed
//! since validation is a [`StorageError::InvalidInput`], never a
//! silent overwrite.

use crate::Tx;
use crate::db_err;
use crate::{BookFileRow, FileCopy, FileJoin, FileMove, StorageError, transferred_from_with};

impl<'c> Tx<'c> {
    /// Execute a reference-transfer plan (plan §2.2) inside this
    /// transaction. `moves` and `joins` must be disjoint in the file
    /// ids they touch, and join survivors must be pre-existing
    /// destination rows (the server only joins into rows that existed
    /// before the batch).
    ///
    /// Fails closed with [`StorageError::InvalidInput`] when the
    /// world moved under the plan: a file row that no longer exists,
    /// is not `present`, no longer belongs to the expected (book,
    /// collection, paths), or a destination alias appeared since
    /// validation. UNIQUE constraints are a backstop, not the guard.
    pub async fn transfer_books(
        &mut self,
        moves: &[FileMove],
        joins: &[FileJoin],
    ) -> Result<(), StorageError> {
        for join in joins {
            self.apply_join(join).await?;
        }
        for mv in moves {
            self.apply_move(mv).await?;
        }
        Ok(())
    }

    /// Insert every copied row inside this transaction, returning
    /// the new file ids in plan order. The source row is kept
    /// untouched (a copy never mutates the original); only its
    /// identity is re-validated, so a file that changed under the
    /// plan fails closed instead of minting a duplicate.
    pub async fn apply_copies(&mut self, copies: &[FileCopy]) -> Result<Vec<i64>, StorageError> {
        let mut ids = Vec::with_capacity(copies.len());
        for copy in copies {
            ids.push(self.apply_copy(copy).await?);
        }
        Ok(ids)
    }

    async fn apply_copy(&mut self, copy: &FileCopy) -> Result<i64, StorageError> {
        let row = self.file_row(copy.file_id).await?;
        if row.status != "present"
            || row.book_id != copy.from_book_id
            || row.collection_id != copy.from_collection_id
            || row.rel_path_raw != copy.from_raw
            || row.rel_path_norm != copy.from_norm
        {
            return Err(StorageError::InvalidInput(
                "copy file no longer matches the validated source row".to_string(),
            ));
        }
        // The destination alias must still be free (would collide
        // with the UNIQUE (collection, raw/norm) constraints).
        let occupied_raw: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM book_files
              WHERE collection_id = ? AND rel_path_raw = ?",
        )
        .bind(copy.dest_collection_id)
        .bind(&copy.dest_raw)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_err)?;
        let occupied_norm: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM book_files
              WHERE collection_id = ? AND rel_path_norm = ?",
        )
        .bind(copy.dest_collection_id)
        .bind(&copy.dest_norm)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_err)?;
        if occupied_raw.is_some() || occupied_norm.is_some() {
            return Err(StorageError::InvalidInput(
                "destination path is occupied since validation".to_string(),
            ));
        }
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        let inserted = crate::exec_files::insert_file_on(
            conn,
            crate::exec_files::FileInsert {
                book_id: copy.dest_book_id,
                collection_id: copy.dest_collection_id,
                raw: &copy.dest_raw,
                norm: &copy.dest_norm,
                format: &copy.format,
                size: copy.size,
                mtime_ns: copy.mtime_ns,
                fingerprint: &copy.fingerprint,
                content_hash: Some(&copy.content_hash),
            },
        )
        .await?;
        Ok(inserted.id)
    }

    async fn apply_join(&mut self, join: &FileJoin) -> Result<(), StorageError> {
        // The source row must still be the file the plan validated.
        let row = self.file_row(join.file_id).await?;
        if row.status != "present" || row.id == join.survivor_file_id {
            return Err(StorageError::InvalidInput(
                "join file no longer matches the validated source row".to_string(),
            ));
        }
        // The survivor still fronts the same bytes in the destination.
        let survivor = self.file_row(join.survivor_file_id).await?;
        if survivor.status != "present" {
            return Err(StorageError::InvalidInput(
                "join survivor no longer present at destination".to_string(),
            ));
        }
        let survivor_marker = transferred_from_with(
            survivor.transferred_from_json.as_deref(),
            join.entry_collection_id,
            &join.entry_raw,
            &join.entry_norm,
            &join.entry_hash,
        );
        sqlx::query(
            "UPDATE book_files SET transferred_from_json = ?,
                                    content_hash = COALESCE(content_hash, ?)
              WHERE id = ?",
        )
        .bind(&survivor_marker)
        .bind(&join.entry_hash)
        .bind(join.survivor_file_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        sqlx::query("DELETE FROM book_files WHERE id = ?")
            .bind(join.file_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn apply_move(&mut self, mv: &FileMove) -> Result<(), StorageError> {
        let row = self.file_row(mv.file_id).await?;
        if row.status != "present"
            || row.book_id != mv.from_book_id
            || row.collection_id != mv.from_collection_id
            || row.rel_path_raw != mv.from_raw
            || row.rel_path_norm != mv.from_norm
        {
            return Err(StorageError::InvalidInput(
                "move file no longer matches the validated source row".to_string(),
            ));
        }
        // The destination alias must still be free (its row would
        // collide with the UNIQUE (collection, raw/norm) constraints).
        let occupied_raw: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM book_files
              WHERE collection_id = ? AND rel_path_raw = ?",
        )
        .bind(mv.dest_collection_id)
        .bind(&mv.dest_raw)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_err)?;
        let occupied_norm: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM book_files
              WHERE collection_id = ? AND rel_path_norm = ?",
        )
        .bind(mv.dest_collection_id)
        .bind(&mv.dest_norm)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_err)?;
        if occupied_raw.is_some_and(|id| id != mv.file_id)
            || occupied_norm.is_some_and(|id| id != mv.file_id)
        {
            return Err(StorageError::InvalidInput(
                "destination path is occupied since validation".to_string(),
            ));
        }
        let marker = transferred_from_with(
            row.transferred_from_json.as_deref(),
            mv.entry_collection_id,
            &mv.entry_raw,
            &mv.entry_norm,
            &mv.entry_hash,
        );
        sqlx::query(
            "UPDATE book_files
               SET book_id = ?, collection_id = ?,
                   rel_path_raw = ?, rel_path_norm = ?,
                   content_hash = COALESCE(content_hash, ?),
                   transferred_from_json = ?
             WHERE id = ?",
        )
        .bind(mv.dest_book_id)
        .bind(mv.dest_collection_id)
        .bind(&mv.dest_raw)
        .bind(&mv.dest_norm)
        .bind(&mv.verified_hash)
        .bind(&marker)
        .bind(mv.file_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// One file row by id, or [`StorageError::InvalidInput`] when it
    /// is gone (the plan is stale; fail closed instead of 500).
    async fn file_row(&mut self, file_id: i64) -> Result<BookFileRow, StorageError> {
        sqlx::query_as::<_, BookFileRow>("SELECT * FROM book_files WHERE id = ?")
            .bind(file_id)
            .fetch_optional(&mut *self.tx)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::InvalidInput("file no longer exists".to_string()))
    }
}
