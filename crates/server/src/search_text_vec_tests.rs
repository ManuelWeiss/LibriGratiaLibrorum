//! `GET /api/v1/search/text` semantic/hybrid handler tests (Phase B).
//!
//! The provider is always the deterministic [`lgl_embed::MockProvider`]
//! (bag-of-words hashing) — it proves wiring, fusion, authz and the
//! mock/real split; it is NOT semantic, and these tests claim nothing
//! beyond that (no paraphrase assertions). Embeddings-off degradation
//! is pinned here too (Phase A default response identical).

use axum::Router;
use axum::http::StatusCode;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::app::build_router;
use crate::state::AppState;
use crate::test_library::{alice_bob_cookies, seed_library_users, two_private_collections};
use crate::test_support::get_with_cookie;

struct VecFx {
    #[allow(dead_code)]
    _dir: tempfile::TempDir,
    db: lgl_storage::Db,
    app: Router,
    alice_cookie: String,
    bob_cookie: String,
    alice_file_id: i64,
}

async fn fixture(embed: bool) -> VecFx {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let mut state = AppState::with_db(dir.path().to_path_buf(), db.clone(), true);
    if embed {
        state =
            state
                .with_embedder(Some(Arc::new(lgl_embed::MockProvider::new(64))
                    as Arc<dyn lgl_embed::EmbeddingProvider>));
    }
    let app = build_router(state).layer(axum::extract::connect_info::MockConnectInfo(
        SocketAddr::from(([127, 0, 0, 1], 40000)),
    ));
    let (alice, bob, _admin) = seed_library_users(&db).await;
    let alice_root = dir.path().join("lib-alice");
    let bob_root = dir.path().join("lib-bob");
    std::fs::create_dir_all(&alice_root).unwrap();
    std::fs::create_dir_all(&bob_root).unwrap();
    let (alice_coll, _bob_coll) = two_private_collections(
        &db,
        &alice,
        &bob,
        alice_root.to_str().unwrap(),
        bob_root.to_str().unwrap(),
        "write",
        "read",
    )
    .await;
    let book = db
        .insert_book("Alice Zebra", "alice zebra", None, None, None, None, None)
        .await
        .unwrap();
    let file = db
        .insert_file(
            book.id,
            alice_coll.id,
            "alice.epub",
            "alice.epub",
            "epub",
            10,
            1,
            "fp-alice",
            None,
        )
        .await
        .unwrap();
    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    VecFx {
        _dir: dir,
        db,
        app,
        alice_cookie,
        bob_cookie,
        alice_file_id: file.id,
    }
}

async fn seed_chunks(fx: &VecFx, embed: bool) {
    use lgl_embed::EmbeddingProvider;
    let chunks = vec![
        lgl_storage::TextChunk {
            chapter_title: Some("Chapter One".to_string()),
            location: "t.xhtml".to_string(),
            chunk_index: 0,
            content: "Bodytextzz zebra alpha content.".to_string(),
        },
        lgl_storage::TextChunk {
            chapter_title: Some("Chapter One".to_string()),
            location: "t.xhtml".to_string(),
            chunk_index: 1,
            content: "The zebra quivers in silence.".to_string(),
        },
    ];
    if embed {
        let mock = lgl_embed::MockProvider::new(64);
        let contents: Vec<String> = chunks.iter().map(|c| c.content.clone()).collect();
        let vecs = mock.embed_documents(&contents).await.unwrap();
        let identity = mock.embedding_identity();
        fx.db
            .index_file_chunks_with_vectors(
                fx.alice_file_id,
                "fp-alice",
                &chunks,
                Some(&vecs),
                Some(&identity),
            )
            .await
            .unwrap();
    } else {
        fx.db
            .index_file_chunks(fx.alice_file_id, "fp-alice", &chunks)
            .await
            .unwrap();
    }
}

async fn get_v(app: Router, uri: &str, cookie: &str) -> (StatusCode, serde_json::Value) {
    let (s, _, b) = get_with_cookie(app, uri, Some(cookie)).await;
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or(serde_json::Value::Null);
    (s, v)
}

#[tokio::test]
async fn default_mode_is_hybrid_with_vectors_and_fulltext_without() {
    // With embedder + vectors: default (no mode) must resolve to hybrid.
    let fx = fixture(true).await;
    seed_chunks(&fx, true).await;
    let (s, v) = get_v(
        fx.app.clone(),
        "/api/v1/search/text?q=Bodytextzz",
        &fx.alice_cookie,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["mode"], "hybrid");
    // Two chunks exist; FTS matches chunk 0 only ("Bodytextzz"), the
    // vector side ranks BOTH (no score floor — top-40 by rank), and the
    // fused union is therefore 2. The overlap (chunk 0) fuses first.
    assert_eq!(v["total"], 2);
    assert_eq!(v["items"].as_array().unwrap().len(), 2);
    // The overlap carries both scores; the FTS snippet is intact.
    assert!(v["items"][0]["fts_rank"].is_number());
    assert!(v["items"][0]["vec_score"].is_number());
    let snippet = v["items"][0]["snippet"].as_str().unwrap();
    assert!(snippet.contains("<b>"), "snippet: {snippet}");

    // Without the embedder (Phase A): default must be fulltext, items
    // identical in the Phase A fields.
    let fx = fixture(false).await;
    seed_chunks(&fx, false).await;
    let (s, v) = get_v(
        fx.app.clone(),
        "/api/v1/search/text?q=Bodytextzz",
        &fx.alice_cookie,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["mode"], "fulltext");
    assert_eq!(v["total"], 1);
    assert!(v["items"][0]["fts_rank"].is_number());
    assert!(v["items"][0]["vec_score"].is_null());
}

#[tokio::test]
async fn explicit_modes_and_unknown_mode() {
    let fx = fixture(true).await;
    seed_chunks(&fx, true).await;
    // semantic: vec scores only, no FTS rank, excerpt without <b>.
    let (s, v) = get_v(
        fx.app.clone(),
        "/api/v1/search/text?q=zebra+quivers+silence&mode=semantic",
        &fx.alice_cookie,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["mode"], "semantic");
    assert!(v["total"].as_i64().unwrap() >= 1);
    // Nearest chunk (chunk_index 1: "The zebra quivers in silence.") —
    // the mock only promises shared-word proximity.
    assert!(v["items"][0]["vec_score"].is_number());
    assert!(v["items"][0]["fts_rank"].is_null());

    // fulltext: Phase A fields identical to the default.
    let (s, v) = get_v(
        fx.app.clone(),
        "/api/v1/search/text?q=Bodytextzz&mode=fulltext",
        &fx.alice_cookie,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["mode"], "fulltext");

    // Unknown mode: 400 invalid_input (never a silent guess).
    let (s, v) = get_v(
        fx.app.clone(),
        "/api/v1/search/text?q=Bodytextzz&mode=bogus",
        &fx.alice_cookie,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn explicit_hybrid_falls_back_when_embeddings_off() {
    let fx = fixture(false).await;
    seed_chunks(&fx, false).await;
    let (s, v) = get_v(
        fx.app.clone(),
        "/api/v1/search/text?q=Bodytextzz&mode=hybrid",
        &fx.alice_cookie,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Degraded: fulltext effective mode (never an error).
    assert_eq!(v["mode"], "fulltext");
    assert_eq!(v["total"], 1);
}

#[tokio::test]
async fn semantic_authz_and_fts_safety() {
    let fx = fixture(true).await;
    seed_chunks(&fx, true).await;
    // Bob never sees alice's vectors, semantically (zero, not an error).
    let (s, v) = get_v(
        fx.app.clone(),
        "/api/v1/search/text?q=zebra+quivers+silence&mode=semantic",
        &fx.bob_cookie,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["total"], 0);
    assert!(v["items"].as_array().unwrap().is_empty());
    // FTS injection-shaped queries never error/500, in any mode.
    let (s, _) = get_v(
        fx.app.clone(),
        "/api/v1/search/text?q=C%2B%2B%3A+foo-bar+(test)&mode=hybrid",
        &fx.alice_cookie,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = get_v(
        fx.app.clone(),
        "/api/v1/search/text?q=foo%22+OR+%221%22%3D%221&mode=semantic",
        &fx.alice_cookie,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
}
