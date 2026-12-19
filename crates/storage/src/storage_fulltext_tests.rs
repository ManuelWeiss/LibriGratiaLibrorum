//! Full-text chunk storage tests (Phase A).

use crate::TextChunk;
use crate::storage_tests::test_db;
use lgl_core::CollectionMode;

async fn seeded() -> (
    tempfile::TempDir,
    crate::Db,
    crate::CollectionRow,
    crate::BookFileRow,
) {
    let (_d, db) = test_db().await;
    let dir = _d;
    let c = db
        .create_collection("fam", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let b = db
        .insert_book("T", "t", None, None, None, None, None)
        .await
        .unwrap();
    let f = db
        .insert_file(b.id, c.id, "a.epub", "a.epub", "epub", 10, 1, "fp1", None)
        .await
        .unwrap();
    (dir, db, c, f)
}

fn chunk(content: &str, idx: i64) -> TextChunk {
    TextChunk {
        chapter_title: Some("Chapter One".to_string()),
        location: "t.xhtml".to_string(),
        chunk_index: idx,
        content: content.to_string(),
    }
}

#[tokio::test]
async fn index_then_search_returns_highlighted_chunk() {
    let (_d, db, c, f) = seeded().await;
    db.index_file_chunks(f.id, "fp1", &[chunk("The quick brown fox jumps.", 0)])
        .await
        .unwrap();
    let (hits, total) = db.search_text(&[c.id], "quick", 10, 0).await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].book_title, "T");
    assert_eq!(hits[0].file_id, f.id);
    assert_eq!(hits[0].chapter_title.as_deref(), Some("Chapter One"));
    assert_eq!(hits[0].location.as_deref(), Some("t.xhtml"));
    assert!(
        hits[0].snippet.contains("<b>"),
        "snippet: {}",
        hits[0].snippet
    );
    // Empty collection list matches nothing.
    let (hits, total) = db.search_text(&[], "quick", 10, 0).await.unwrap();
    assert_eq!(total, 0);
    assert!(hits.is_empty());
}

#[tokio::test]
async fn reindex_same_fingerprint_stable_and_change_reindexes() {
    let (_d, db, c, f) = seeded().await;
    db.index_file_chunks(f.id, "fp1", &[chunk("Alpha content here.", 0)])
        .await
        .unwrap();
    assert_eq!(
        db.chunk_state_fingerprint(f.id).await.unwrap().as_deref(),
        Some("fp1")
    );
    // Re-index (same content): stable chunk_index.
    db.index_file_chunks(f.id, "fp1", &[chunk("Alpha content here.", 0)])
        .await
        .unwrap();
    let (hits, _) = db.search_text(&[c.id], "alpha", 10, 0).await.unwrap();
    assert_eq!(hits.len(), 1);
    // Changed content re-indexes (old term no longer matches).
    db.index_file_chunks(f.id, "fp2", &[chunk("Beta content now.", 0)])
        .await
        .unwrap();
    let (hits, total) = db.search_text(&[c.id], "alpha", 10, 0).await.unwrap();
    assert_eq!(total, 0);
    assert!(hits.is_empty());
    let (_, total) = db.search_text(&[c.id], "beta", 10, 0).await.unwrap();
    assert_eq!(total, 1);
}

#[tokio::test]
async fn cascade_delete_file_and_book_removes_chunks_and_fts() {
    let (_d, db, c, f) = seeded().await;
    db.index_file_chunks(f.id, "fp1", &[chunk("Ephemeral word.", 0)])
        .await
        .unwrap();
    let (hits, _) = db.search_text(&[c.id], "ephemeral", 10, 0).await.unwrap();
    assert_eq!(hits.len(), 1);
    // Delete the book_files row: chunks + FTS must go (ON DELETE CASCADE).
    sqlx::query("DELETE FROM book_files WHERE id = ?")
        .bind(f.id)
        .execute(db.pool())
        .await
        .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chunks")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 0);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chunk_index_state")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 0);
    let (hits, total) = db.search_text(&[c.id], "ephemeral", 10, 0).await.unwrap();
    assert_eq!(total, 0);
    assert!(hits.is_empty());
}

#[tokio::test]
async fn fts5_special_chars_never_error_or_widen() {
    let (_d, db, c, f) = seeded().await;
    db.index_file_chunks(f.id, "fp1", &[chunk("Foo bar baz.", 0)])
        .await
        .unwrap();
    for q in [
        "C++: foo-bar (test)",
        "\"unbalanced",
        "OR 1=1",
        "foo\" OR \"1\"=\"1",
        "foo*",
        "foo NEAR bar",
    ] {
        let r = db.search_text(&[c.id], q, 10, 0).await;
        assert!(r.is_ok(), "query {q:?} must not error");
        let (_, total) = r.unwrap();
        assert!(total <= 1, "query {q:?} must never widen: {total}");
    }
}

#[tokio::test]
async fn authz_hidden_collection_sees_zero_hits() {
    let (_d, db, c, f) = seeded().await;
    db.index_file_chunks(f.id, "fp1", &[chunk("Secret word here.", 0)])
        .await
        .unwrap();
    // A caller with no access (different collection id) sees zero hits
    // even though chunks exist.
    let (hits, total) = db
        .search_text(&[c.id + 999], "secret", 10, 0)
        .await
        .unwrap();
    assert_eq!(total, 0);
    assert!(hits.is_empty());
}

#[tokio::test]
async fn move_between_collections_keeps_search_via_new_authz() {
    let (_d, db, c, f) = seeded().await;
    let other = db
        .create_collection("other", "/tmp2", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    db.index_file_chunks(f.id, "fp1", &[chunk("Roaming word here.", 0)])
        .await
        .unwrap();
    // Move the file row to the other collection (chunks follow file_id).
    sqlx::query("UPDATE book_files SET collection_id = ? WHERE id = ?")
        .bind(other.id)
        .bind(f.id)
        .execute(db.pool())
        .await
        .unwrap();
    let (hits, total) = db.search_text(&[other.id], "roaming", 10, 0).await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(hits.len(), 1);
    let (hits, total) = db.search_text(&[c.id], "roaming", 10, 0).await.unwrap();
    assert_eq!(total, 0);
    assert!(hits.is_empty());
}
