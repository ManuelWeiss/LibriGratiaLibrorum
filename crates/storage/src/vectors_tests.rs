//! Semantic vector storage tests (Phase B): BLOB round-trip, cosine
//! ranking, RRF fusion, cascade, FTS safety, collection authz, and
//! embedding-identity invalidation. The DB layer has no provider dep:
//! vectors arrive as plain `Vec<f32>`; the mock-provider end-to-end path
//! is covered in `crates/embed` + the scanner/server suites.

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

/// Unit-ish vectors over 4 dims (identity basis-ish, already normalized):
/// e0 = cat vector, e1 = dog vector, e2 = orthogonal.
fn cat() -> Vec<f32> {
    vec![1.0, 0.0, 0.0, 0.5]
}
fn normalize(v: &[f32]) -> Vec<f32> {
    let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > f32::EPSILON {
        v.iter().map(|x| x / n).collect()
    } else {
        v.to_vec()
    }
}

#[tokio::test]
async fn vectors_round_trip_and_has_vectors() {
    let (_d, db, _c, f) = seeded().await;
    assert!(!db.has_vectors().await.unwrap());
    db.index_file_chunks_with_vectors(
        f.id,
        "fp1",
        &[chunk("Cat content here.", 0)],
        Some(&[normalize(&cat())]),
        Some("mock/hashing:4:lgl-embed/0.1.0"),
    )
    .await
    .unwrap();
    assert!(db.has_vectors().await.unwrap());
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chunk_vectors")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 1);
    let blob: Vec<u8> = sqlx::query_scalar("SELECT embedding FROM chunk_vectors")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(blob.len(), 4 * 4);
    let st = db.chunk_state(f.id).await.unwrap().unwrap();
    assert_eq!(st.fingerprint.as_deref(), Some("fp1"));
    assert_eq!(
        st.embedding_identity.as_deref(),
        Some("mock/hashing:4:lgl-embed/0.1.0")
    );
    // Text-only index leaves identity NULL (Phase A shape preserved).
    db.index_file_chunks(f.id, "fp2", &[chunk("No vectors here.", 0)])
        .await
        .unwrap();
    let st = db.chunk_state(f.id).await.unwrap().unwrap();
    assert_eq!(st.fingerprint.as_deref(), Some("fp2"));
    assert_eq!(st.embedding_identity, None);
    assert!(!db.has_vectors().await.unwrap());
}

#[tokio::test]
async fn semantic_returns_nearest_chunk_by_cosine() {
    let (_d, db, c, f) = seeded().await;
    let chunks = vec![
        chunk("Cat content here.", 0),
        chunk("Dog content here.", 1),
        chunk("Other content here.", 2),
    ];
    let vecs = vec![
        normalize(&cat()),
        normalize(&[0.8, 0.6, 0.0, 0.0]),
        normalize(&[0.0, 0.0, 1.0, 0.0]),
    ];
    db.index_file_chunks_with_vectors(
        f.id,
        "fp1",
        &chunks,
        Some(&vecs),
        Some("mock/hashing:4:lgl-embed/0.1.0"),
    )
    .await
    .unwrap();
    // Query exactly on the cat vector: nearest must be chunk 0, and the
    // ordering must put the dog vector above the orthogonal one.
    let (hits, total) = db
        .search_text_full(
            &[c.id],
            "unrelated fts query",
            Some(&normalize(&cat())),
            crate::TextSearchMode::Semantic,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(total, 3);
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[0].chunk_id, 1);
    assert!(hits[0].vec_score.unwrap() > 0.99);
    assert!(hits[0].fts_rank.is_none());
    assert_eq!(hits[0].snippet.as_str(), "Cat content here.");
    assert_eq!(hits[1].chunk_id, 2);
    assert_eq!(hits[2].chunk_id, 3);
    // Empty collection list matches nothing (Phase A fail-closed rule).
    let (hits, total) = db
        .search_text_full(
            &[],
            "q",
            Some(&normalize(&cat())),
            crate::TextSearchMode::Semantic,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(total, 0);
    assert!(hits.is_empty());
}

#[tokio::test]
async fn hybrid_fuses_both_sources_with_overlap_on_top() {
    let (_d, db, c, f) = seeded().await;
    // Chunk 0: FTS+vec overlap. Chunk 1: FTS-only (unrelated vector).
    // Chunk 2: vec-only (unrelated words).
    let chunks = vec![
        chunk("Zebra zebra zebra.", 0),
        chunk("Zebra zebra zebra.", 1),
        chunk("Xylophone xylophone.", 2),
    ];
    let vecs = vec![
        normalize(&cat()),
        normalize(&[0.0, 0.0, 1.0, 0.0]),
        normalize(&cat()),
    ];
    db.index_file_chunks_with_vectors(
        f.id,
        "fp1",
        &chunks,
        Some(&vecs),
        Some("mock/hashing:4:lgl-embed/0.1.0"),
    )
    .await
    .unwrap();
    let (hits, total) = db
        .search_text_full(
            &[c.id],
            "zebra",
            Some(&normalize(&cat())),
            crate::TextSearchMode::Hybrid,
            10,
            0,
        )
        .await
        .unwrap();
    // FTS matches chunks 0,1; vec matches 0,2 -> union of 3.
    assert_eq!(total, 3);
    assert_eq!(hits.len(), 3);
    // The overlap (chunk 0) must be ranked first: it appears in both
    // top-40 lists, so its RRF beats either single-source hit.
    let overlap = hits
        .iter()
        .position(|h| h.chunk_id == hits[0].chunk_id)
        .unwrap();
    assert_eq!(overlap, 0);
    assert!(hits[0].fts_rank.is_some());
    assert!(hits[0].vec_score.is_some());
    assert!(hits[0].snippet.contains("<b>"), "FTS snippet kept");
    // Semantic-only hit carries a plain excerpt (no <b> markup).
    let vec_only = hits.iter().find(|h| h.fts_rank.is_none()).unwrap();
    assert!(!vec_only.snippet.contains("<b>"));
}

#[tokio::test]
async fn cascade_delete_file_removes_chunks_fts_and_vectors() {
    let (_d, db, c, f) = seeded().await;
    db.index_file_chunks_with_vectors(
        f.id,
        "fp1",
        &[chunk("Ephemeral word.", 0)],
        Some(&[normalize(&cat())]),
        Some("mock/hashing:4:lgl-embed/0.1.0"),
    )
    .await
    .unwrap();
    assert!(db.has_vectors().await.unwrap());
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
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chunk_vectors")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 0);
    let (hits, total) = db
        .search_text_full(
            &[c.id],
            "ephemeral",
            Some(&normalize(&cat())),
            crate::TextSearchMode::Hybrid,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(total, 0);
    assert!(hits.is_empty());
}

#[tokio::test]
async fn fts_special_chars_never_error_in_hybrid_or_semantic() {
    let (_d, db, c, f) = seeded().await;
    db.index_file_chunks_with_vectors(
        f.id,
        "fp1",
        &[chunk("Zebra foo bar.", 0)],
        Some(&[normalize(&cat())]),
        Some("mock/hashing:4:lgl-embed/0.1.0"),
    )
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
        for mode in [
            crate::TextSearchMode::Hybrid,
            crate::TextSearchMode::Semantic,
        ] {
            let r = db
                .search_text_full(&[c.id], q, Some(&normalize(&cat())), mode, 10, 0)
                .await;
            assert!(r.is_ok(), "query {q:?} mode {mode:?} must not error");
        }
    }
}

#[tokio::test]
async fn authz_semantic_one_collection_user_gets_only_own_hits() {
    let (_d, db, c, f) = seeded().await;
    let other = db
        .create_collection("other", "/tmp2", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    // All vectors in the FAMILY collection; a caller with ONLY the other
    // collection sees nothing semantically (no cross-collection leak, and
    // no post-LIMIT empty page: the filter runs before the scan).
    db.index_file_chunks_with_vectors(
        f.id,
        "fp1",
        &[chunk("Secret word here.", 0)],
        Some(&[normalize(&cat())]),
        Some("mock/hashing:4:lgl-embed/0.1.0"),
    )
    .await
    .unwrap();
    let (hits, total) = db
        .search_text_full(
            &[other.id],
            "secret",
            Some(&normalize(&cat())),
            crate::TextSearchMode::Semantic,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(total, 0);
    assert!(hits.is_empty());
    // And hybrid with only the other collection is empty too.
    let (hits, total) = db
        .search_text_full(
            &[other.id],
            "secret",
            Some(&normalize(&cat())),
            crate::TextSearchMode::Hybrid,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(total, 0);
    assert!(hits.is_empty());
    // The owning collection does get its hit semantically.
    let (hits, total) = db
        .search_text_full(
            &[c.id],
            "secret",
            Some(&normalize(&cat())),
            crate::TextSearchMode::Semantic,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(hits.len(), 1);
}

#[tokio::test]
async fn embedding_identity_change_forces_reembed() {
    let (_d, db, _c, f) = seeded().await;
    db.index_file_chunks_with_vectors(
        f.id,
        "fp1",
        &[chunk("Alpha content here.", 0)],
        Some(&[normalize(&cat())]),
        Some("model-a:4:lgl-embed/0.1.0"),
    )
    .await
    .unwrap();
    // Same fingerprint, different identity: the fingerprint-only check
    // alone would NOT skip (scanner compares both columns) — prove the
    // stored identity differs and a re-index replaces old vectors with
    // NEW-width ones (blob length changes 16 -> 8).
    let st = db.chunk_state(f.id).await.unwrap().unwrap();
    assert_eq!(
        st.embedding_identity.as_deref(),
        Some("model-a:4:lgl-embed/0.1.0")
    );
    db.index_file_chunks_with_vectors(
        f.id,
        "fp1",
        &[chunk("Alpha content here.", 0)],
        Some(&[normalize(&[0.0, 1.0])]),
        Some("model-a:2:lgl-embed/0.1.0"),
    )
    .await
    .unwrap();
    let blob: Vec<u8> = sqlx::query_scalar("SELECT embedding FROM chunk_vectors")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(blob.len(), 2 * 4, "old 4-wide vector must be replaced");
    let st = db.chunk_state(f.id).await.unwrap().unwrap();
    assert_eq!(
        st.embedding_identity.as_deref(),
        Some("model-a:2:lgl-embed/0.1.0")
    );
    // A caller with a 4-wide query now skips the 2-wide blob (no crash).
    let hits = db
        .vector_candidates(&[_c.id], &normalize(&cat()), 10)
        .await
        .unwrap();
    assert!(hits.is_empty());
}

#[tokio::test]
async fn embedding_count_mismatch_fails_instead_of_partial_write() {
    let (_d, db, _c, f) = seeded().await;
    let r = db
        .index_file_chunks_with_vectors(
            f.id,
            "fp1",
            &[chunk("Alpha content here.", 0), chunk("Beta content.", 1)],
            Some(&[normalize(&cat())]),
            Some("model-a:4:lgl-embed/0.1.0"),
        )
        .await;
    assert!(r.is_err());
    // Transaction rolled back: no chunks, no state row.
    assert!(db.chunk_state(f.id).await.unwrap().is_none());
    // Vectors with a NULL identity are refused the same way.
    let r = db
        .index_file_chunks_with_vectors(
            f.id,
            "fp1",
            &[chunk("Alpha content here.", 0)],
            Some(&[normalize(&cat())]),
            None,
        )
        .await;
    assert!(r.is_err());
    assert!(db.chunk_state(f.id).await.unwrap().is_none());
}
