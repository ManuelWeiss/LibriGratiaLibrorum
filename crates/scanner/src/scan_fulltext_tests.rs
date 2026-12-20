//! Scanner full-text hook tests (Phase B): scans embed vectors when a
//! provider is configured; a model/identity change re-embeds on rescan;
//! no embedder preserves Phase A (text only, no vectors).

use crate::scanner_tests::{sample_epub, test_opts, test_setup};
use lgl_embed::MockProvider;
use std::sync::Arc;

async fn vec_count(db: &lgl_storage::Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM chunk_vectors")
        .fetch_one(db.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn scan_with_mock_embedder_indexes_vectors() {
    let (_dir, db, root, cache) = test_setup().await;
    std::fs::write(
        root.join("book.epub"),
        sample_epub("Zebra Tales", "Zed Zed", "The zebra quivers in silence."),
    )
    .unwrap();
    let mut opts = test_opts(&cache);
    opts.embedder = Some(Arc::new(MockProvider::new(16)) as Arc<dyn lgl_embed::EmbeddingProvider>);
    crate::scan_collection(&db, "main", &opts).await.unwrap();
    assert!(vec_count(&db).await > 0, "scan must embed chunks");
    assert!(db.has_vectors().await.unwrap());
    let st = db
        .chunk_state(
            sqlx::query_scalar("SELECT id FROM book_files LIMIT 1")
                .fetch_one(db.pool())
                .await
                .unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        st.embedding_identity.as_deref(),
        Some("mock/hashing:16:lgl-embed/0.1.0")
    );
    // Rescan with the same provider: identity + fingerprint match, so
    // vectors are NOT rewritten (same rows survive).
    let before = vec_count(&db).await;
    crate::scan_collection(&db, "main", &opts).await.unwrap();
    assert_eq!(vec_count(&db).await, before);
}

#[tokio::test]
async fn scan_model_change_reindexes_vectors() {
    let (_dir, db, root, cache) = test_setup().await;
    std::fs::write(
        root.join("book.epub"),
        sample_epub("Zebra Tales", "Zed Zed", "The zebra quivers in silence."),
    )
    .unwrap();
    let mut opts = test_opts(&cache);
    opts.embedder = Some(Arc::new(MockProvider::new(16)) as Arc<dyn lgl_embed::EmbeddingProvider>);
    crate::scan_collection(&db, "main", &opts).await.unwrap();
    // Change only the configured width: identity differs, so the rescan
    // must re-embed (16-wide vectors replaced by 8-wide ones).
    let mut opts2 = test_opts(&cache);
    opts2.embedder = Some(Arc::new(MockProvider::new(8)) as Arc<dyn lgl_embed::EmbeddingProvider>);
    crate::scan_collection(&db, "main", &opts2).await.unwrap();
    let lens: Vec<i64> = sqlx::query_scalar("SELECT LENGTH(embedding) FROM chunk_vectors")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert!(!lens.is_empty());
    assert_eq!(lens[0], 8 * 4, "re-embedded at the new width");
}

#[tokio::test]
async fn scan_without_embedder_is_text_only() {
    let (_dir, db, root, cache) = test_setup().await;
    std::fs::write(
        root.join("book.epub"),
        sample_epub("Zebra Tales", "Zed Zed", "The zebra quivers in silence."),
    )
    .unwrap();
    crate::scan_collection(&db, "main", &test_opts(&cache))
        .await
        .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chunks")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(n > 0, "Phase A text chunks still indexed");
    assert_eq!(vec_count(&db).await, 0);
    assert!(!db.has_vectors().await.unwrap());
}
