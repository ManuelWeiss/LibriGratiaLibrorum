//! Provider-candidates contract tests (auth matrix + provider
//! validation + happy path against a local fixture mirror).
//!
//! Live calls never hit the real Open Library: `AppState` points the
//! provider origin at a local `127.0.0.1` mirror (test-only override)
//! serving the same trimmed recordings as `providers_tests`. The
//! guard's HTTPS/SNI/refused-before-handshake rules are covered in
//! `egress_tests` against the local TLS rig, not here.

use axum::Router;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::StatusCode;
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::contract_client::*;
use crate::contract_map::NONEXISTENT_UUID;
use crate::contract_spec::*;
use crate::test_library::{seed_library_users, two_private_collections};
use crate::test_support::{cookie_from, login_ok};

// Same trimmed recordings as `providers_tests` (kept in sync by hand:
// keys/titles/authors/years below are the real Open Library values).
const SEARCH_JSON: &str = r#"{"numFound":1,"docs":[{"key":"/works/OL17618370W","title":"Clean Code","author_name":["Robert C. Martin"],"first_publish_year":2008,"cover_i":8065615}]}"#;
const ISBN_JSON: &str = r#"{"key":"/books/OL26222911M","title":"Clean Code","publish_date":"July 2008","covers":[15126503],"isbn_13":["9780132350884"]}"#;

struct ProviderFx {
    _dir: tempfile::TempDir,
    db: lgl_storage::Db,
    app: Router,
    alice_cookie: String,
    bob_cookie: String,
    alice_book_uuid: String,
    bob_book_uuid: String,
    _mirror: tokio::task::JoinHandle<()>,
}

/// Local fixture mirror: serves SEARCH_JSON for `/search.json*` and
/// ISBN_JSON for `/isbn/*.json`, one request per connection.
async fn spawn_mirror() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 8192];
            let Ok(n) = sock.read(&mut buf).await else {
                continue;
            };
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = if request.contains("/isbn/") {
                ISBN_JSON
            } else {
                SEARCH_JSON
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.flush().await;
        }
    });
    (base, handle)
}

async fn provider_fixture() -> ProviderFx {
    let (base, mirror) = spawn_mirror().await;
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let (alice, bob, _admin) = seed_library_users(&db).await;
    let alice_root = dir.path().join("lib-alice");
    let bob_root = dir.path().join("lib-bob");
    std::fs::create_dir_all(&alice_root).unwrap();
    std::fs::create_dir_all(&bob_root).unwrap();
    let (alice_coll, bob_coll) = two_private_collections(
        &db,
        &alice,
        &bob,
        alice_root.to_str().unwrap(),
        bob_root.to_str().unwrap(),
        "write",
        "read",
    )
    .await;
    let zed = db.ensure_author("Zed Author").await.unwrap();

    async fn add_book(
        db: &lgl_storage::Db,
        title: &str,
        coll_id: i64,
        rel: &str,
        root: &std::path::Path,
        author_id: i64,
    ) -> (lgl_storage::BookRow, lgl_storage::BookFileRow) {
        let book = db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
        db.link_author(book.id, author_id, 0).await.unwrap();
        let bytes = crate::test_build::epub_bytes();
        let file = db
            .insert_file(
                book.id,
                coll_id,
                rel,
                rel,
                "epub",
                bytes.len() as i64,
                1,
                &format!("fp-{title}"),
                None,
            )
            .await
            .unwrap();
        std::fs::write(root.join(rel), &bytes).unwrap();
        (book, file)
    }

    let (alice_book, _alice_file) = add_book(
        &db,
        "Alice Zebra",
        alice_coll.id,
        "alice.epub",
        &alice_root,
        zed,
    )
    .await;
    let (bob_book, _bob_file) =
        add_book(&db, "Bob Zebra", bob_coll.id, "bob.epub", &bob_root, zed).await;
    // Alice's book carries the ISBN the mirror serves its ISBN fixture for.
    db.insert_identifier(alice_book.id, "isbn", "9780132350884")
        .await
        .unwrap();

    let mut state = crate::state::AppState::with_db_roots_and_basic(
        dir.path().to_path_buf(),
        db.clone(),
        true,
        false,
        vec![],
    );
    state.test_provider_base = Some(base.clone());
    let app = crate::app::build_router(state);
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let alice_cookie = cookie_from(&ah);
    let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
    let bob_cookie = cookie_from(&bh);
    ProviderFx {
        _dir: dir,
        db,
        app,
        alice_cookie,
        bob_cookie,
        alice_book_uuid: alice_book.uuid,
        bob_book_uuid: bob_book.uuid,
        _mirror: mirror,
    }
}

#[tokio::test]
async fn provider_candidates_contract() {
    let fx = provider_fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Happy path: writer (alice holds write) gets 200 candidates.
    let uri = format!(
        "/api/v1/books/{}/provider-candidates?provider=openlibrary",
        fx.alice_book_uuid
    );
    let (status, _, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_valid_response_body(
        &spec,
        "get",
        "/api/v1/books/{uuid}/provider-candidates",
        status,
        &body,
    );
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(v["candidates"][0]["ol_key"], "/books/OL26222911M");
    assert_eq!(v["candidates"][0]["title"], "Clean Code");
    assert_eq!(v["candidates"][0]["first_publish_year"], 2008);
    assert_eq!(v["candidates"][0]["cover_id"], 15126503);
    assert_eq!(v["candidates"][0]["isbn"], "9780132350884");

    // Missing `provider` defaults to openlibrary (same 200).
    let uri_default = format!("/api/v1/books/{}/provider-candidates", fx.alice_book_uuid);
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), &uri_default, Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(
        &spec,
        "get",
        "/api/v1/books/{uuid}/provider-candidates",
        status,
        &body,
    );

    // Visible but read-only (bob holds read only): 403 forbidden
    // (mirrors the single-edit gate; existence is already authorized
    // to be revealed by the detail read).
    let uri_bob = format!("/api/v1/books/{}/provider-candidates", fx.bob_book_uuid);
    let (status, headers, resp) =
        get_with_cookie(fx.app.clone(), &uri_bob, Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let v = assert_problem(&spec, &headers, &resp, status);
    assert_eq!(v["title"], "forbidden");

    // Invisible and nonexistent are the byte-identical 404.
    let invisible = format!("/api/v1/books/{}/provider-candidates", fx.bob_book_uuid);
    let (s_inv, _, b_inv) =
        get_with_cookie(fx.app.clone(), &invisible, Some(&fx.alice_cookie)).await;
    let nonexistent = format!("/api/v1/books/{NONEXISTENT_UUID}/provider-candidates");
    let (s_non, _, b_non) =
        get_with_cookie(fx.app.clone(), &nonexistent, Some(&fx.alice_cookie)).await;
    assert_eq!(s_inv, StatusCode::NOT_FOUND);
    assert_eq!(s_non, StatusCode::NOT_FOUND);
    assert_eq!(
        b_inv, b_non,
        "invisible must be byte-identical to nonexistent"
    );

    // Unknown provider is 422 (never 404) listing the supported list.
    let unknown = format!(
        "/api/v1/books/{}/provider-candidates?provider=bogus",
        fx.alice_book_uuid
    );
    let (status, headers, resp) =
        get_with_cookie(fx.app.clone(), &unknown, Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &headers, &resp, status);
    assert_eq!(v["title"], "unknown_provider");
    assert!(
        String::from_utf8_lossy(&resp).contains("openlibrary"),
        "422 must list supported values: {}",
        String::from_utf8_lossy(&resp)
    );

    // Unauthenticated is 401 (before any provider validation or lookup).
    let (status, headers, resp) = get_with_cookie(fx.app.clone(), &uri_default, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &headers, &resp, status);
    assert_eq!(v["title"], "unauthenticated");
    let _ = fx.db;
}
