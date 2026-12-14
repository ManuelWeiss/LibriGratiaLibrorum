//! Storage tests: transaction commit/rollback, provenance/progress helpers, split.

use crate::{
    ProgressData, StorageError, parse_progress, progress_file_refs, progress_to_json,
    provenance_with_merged_from, provenance_with_merged_into,
};
use lgl_core::CollectionMode;

use super::storage_tests::test_db;
#[tokio::test]
async fn tx_commit_and_rollback() {
    let (_d, db) = test_db().await;
    let mut tx = db.transaction().await.unwrap();
    let b = tx
        .insert_book("Tx Book", "tx book", None, None, None, None, None)
        .await
        .unwrap();
    tx.outbox_emit("BookCreated", "{}").await.unwrap();
    tx.commit().await.unwrap();
    assert!(db.get_book(b.id).await.is_ok());
    assert_eq!(db.outbox_claim(10, 60, "w").await.unwrap().len(), 1);
    // Uncommitted work vanishes with the transaction.
    let mut tx2 = db.transaction().await.unwrap();
    let b2 = tx2
        .insert_book("Lost Book", "lost book", None, None, None, None, None)
        .await
        .unwrap();
    drop(tx2);
    assert!(matches!(
        db.get_book(b2.id).await,
        Err(StorageError::NotFound(_))
    ));
}

#[test]
fn provenance_helpers_accumulate_and_preserve() {
    let s = provenance_with_merged_from(r#"{"v":1}"#, &["a".to_string()]);
    let s = provenance_with_merged_from(&s, &["b".to_string(), "a".to_string()]);
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["merged_from"], serde_json::json!(["a", "b"]));
    // Merge-into preserves a prior merged_from list.
    let s = provenance_with_merged_into(&s, "survivor");
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["merged_from"], serde_json::json!(["a", "b"]));
    assert_eq!(v["merged_into_uuid"], "survivor");
    // Corrupt priors are replaced, never kept or panicked on.
    let s = provenance_with_merged_from("not json", &["x".to_string()]);
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["merged_from"], serde_json::json!(["x"]));
}

#[test]
fn progress_file_refs_accept_two_spellings_only() {
    assert_eq!(
        progress_file_refs(Some(r#"{"v":1,"file_id":7}"#)),
        (Some(7), None)
    );
    assert_eq!(
        progress_file_refs(Some(r#"{"v":1,"file_uuid":"abc"}"#)),
        (None, Some("abc".to_string()))
    );
    // No ref, wrong types, unparsable, non-object: no move.
    assert_eq!(
        progress_file_refs(Some(r#"{"v":1,"percent":1}"#)),
        (None, None)
    );
    assert_eq!(progress_file_refs(Some(r#"{"file_id":"7"}"#)), (None, None));
    assert_eq!(progress_file_refs(Some("nope")), (None, None));
    assert_eq!(progress_file_refs(Some("[1]")), (None, None));
    assert_eq!(progress_file_refs(None), (None, None));
}

#[test]
fn progress_roundtrip_and_fail_closed_parse() {
    // Full envelope round-trips through parse + serialize.
    let data = ProgressData {
        file_id: Some(7),
        file_uuid: Some("00000000-0000-7000-8000-000000000002".to_string()),
        cfi: Some("epubcfi(/6/4!/4/2:0)".to_string()),
        percent: Some(42.5),
        page: Some(3),
        position_hex: Some("0001".to_string()),
    };
    let json = progress_to_json(&data).expect("present position serializes");
    assert_eq!(parse_progress(Some(&json)), data);
    // Percent accepts both spellings (integers from old seeds).
    assert_eq!(
        parse_progress(Some(r#"{"v":1,"percent":90}"#)).percent,
        Some(90.0)
    );
    // Corrupt / non-object / wrong-typed blobs fail closed to empty.
    assert_eq!(parse_progress(Some("nope")), ProgressData::default());
    assert_eq!(parse_progress(Some("[1]")), ProgressData::default());
    assert_eq!(parse_progress(None), ProgressData::default());
    assert_eq!(
        parse_progress(Some(r#"{"percent":"42"}"#)),
        ProgressData::default()
    );
    // An all-absent position stores as SQL NULL, never {"v":1}.
    assert_eq!(progress_to_json(&ProgressData::default()), None);
}

#[tokio::test]
async fn split_book_moves_state_with_the_file() {
    let (_d, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let b = db
        .insert_book("Split Me", "split me", None, None, None, None, None)
        .await
        .unwrap();
    let f1 = db
        .insert_file(b.id, c.id, "a.epub", "a.epub", "epub", 10, 1, "fp1", None)
        .await
        .unwrap();
    let f2 = db
        .insert_file(b.id, c.id, "b.epub", "b.epub", "epub", 10, 1, "fp2", None)
        .await
        .unwrap();
    let u = db.create_user("alice", None, "h", "user").await.unwrap();
    // Alice's progress names f2 (moves), bob's names nothing (stays).
    let bob = db.create_user("bob", None, "h", "user").await.unwrap();
    sqlx::query(
        "INSERT INTO user_book_state (user_id, book_id, rating, progress_json, updated_at)
             VALUES (?, ?, 4, ?, '2026-01-01 00:00:00')",
    )
    .bind(u.id)
    .bind(b.id)
    .bind(serde_json::json!({"v": 1, "file_id": f2.id}).to_string())
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO user_book_state (user_id, book_id, rating, progress_json, updated_at)
             VALUES (?, ?, 2, ?, '2026-01-01 00:00:00')",
    )
    .bind(bob.id)
    .bind(b.id)
    .bind(r#"{"v":1,"percent":1}"#)
    .execute(db.pool())
    .await
    .unwrap();
    let mut tx = db.transaction().await.unwrap();
    let new_id = tx.split_book(b.id, &[f2.id]).await.unwrap();
    tx.commit().await.unwrap();
    assert!(new_id != b.id);
    let moved: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_book_state WHERE book_id = ? AND user_id = ?",
    )
    .bind(new_id)
    .bind(u.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(moved, 1, "f2 progress follows f2");
    let stayed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_book_state WHERE book_id = ? AND user_id = ?",
    )
    .bind(b.id)
    .bind(bob.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(stayed, 1, "no-ref progress stays");
    // Re-validate: splitting the last file is InvalidInput.
    let mut tx = db.transaction().await.unwrap();
    assert!(matches!(
        tx.split_book(b.id, &[f1.id]).await,
        Err(StorageError::InvalidInput(_))
    ));
    drop(tx);
    // Migration 0005 backfilled ordinary books.
    assert_eq!(
        db.get_book(b.id).await.unwrap().provenance_json,
        r#"{"v":1}"#
    );
}
