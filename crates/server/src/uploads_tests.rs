//! Managed-upload security + happy-path tests.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, StatusCode, header};
use std::net::SocketAddr;
use tower::ServiceExt;

use crate::app::build_router;
use crate::test_build::{bomb_epub_bytes, real_epub_bytes, real_mobi_bytes};
use crate::test_extra::{assert_problem_title, seed_token};
use crate::test_library::{alice_bob_cookies, seed_library_users};
use crate::test_support::db_app;

const BOUNDARY: &str = "----lglboundary1234";

fn multipart_body(filename: &str, content_type: &str, bytes: &[u8]) -> Vec<u8> {
    let header = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
    );
    let mut body = header.into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    body
}

async fn upload(
    app: Router,
    cookie: Option<&str>,
    bearer: Option<&str>,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/uploads")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        );
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    if let Some(t) = bearer {
        req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let res = app
        .oneshot(
            req.body(Body::from(multipart_body(filename, content_type, bytes)))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, body)
}

struct UploadFx {
    _dir: tempfile::TempDir,
    db: lgl_storage::Db,
    app: Router,
    alice_cookie: String,
    bob_cookie: String,
    lib: std::path::PathBuf,
}

async fn upload_fixture() -> UploadFx {
    let (dir, db, app) = db_app(true).await;
    let (alice, _bob, _admin) = seed_library_users(&db).await;
    let lib = dir.path().join("up-lib");
    std::fs::create_dir_all(&lib).unwrap();
    let coll = db
        .create_collection(
            "up-target",
            lib.to_str().unwrap(),
            lgl_core::CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    UploadFx {
        _dir: dir,
        db,
        app,
        alice_cookie,
        bob_cookie,
        lib,
    }
}

fn app_with(
    dir: &tempfile::TempDir,
    db: &lgl_storage::Db,
    cap: u64,
    coll: Option<String>,
) -> Router {
    let state =
        crate::state::AppState::with_db_roots(dir.path().to_path_buf(), db.clone(), true, vec![])
            .with_upload_limits(cap, coll);
    build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
}

#[tokio::test]
async fn upload_happy_path_then_visible() {
    let fx = upload_fixture().await;
    let bytes = real_epub_bytes("Upload Title", "Upload Author");
    let (s, _, body) = upload(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        None,
        "my-book.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["deduplicated"], serde_json::json!(false));
    let book_uuid = v["book_uuid"].as_str().unwrap().to_string();
    // Visible in the library as the owner (search post-filter).
    let (s, _, body) = crate::test_support::get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Upload",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1, "{v}");
    // File exists on disk under the managed root.
    assert!(fx.lib.join("my-book.epub").exists(), "dest file on disk");
    // Bob (no access) cannot see it.
    let (s, _, body) =
        crate::test_support::get_with_cookie(fx.app.clone(), "/api/v1/books", Some(&fx.bob_cookie))
            .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 0);
    let (s, _, _) = crate::test_support::get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{book_uuid}"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn upload_dedupe_second_is_flagged() {
    let fx = upload_fixture().await;
    let bytes = real_epub_bytes("Dedupe Title", "Dedupe Author");
    let (s1, _, b1) = upload(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        None,
        "a.epub",
        "application/octet-stream",
        &bytes,
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED);
    let v1: serde_json::Value = serde_json::from_slice(&b1).unwrap();
    let (s2, _, b2) = upload(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        None,
        "other-name.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b2));
    let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
    assert_eq!(v2["deduplicated"], serde_json::json!(true));
    assert_eq!(v1["book_uuid"], v2["book_uuid"]);
    assert_eq!(v1["file_id"], v2["file_id"]);
    // Only one dest file.
    let mut n = 0;
    for e in std::fs::read_dir(&fx.lib).unwrap() {
        e.unwrap();
        n += 1;
    }
    assert_eq!(n, 1, "dedupe must not write a second file");
}

#[tokio::test]
async fn upload_bad_type_and_mobi_spoof() {
    let fx = upload_fixture().await;
    // Text bytes wearing an .epub name + epub MIME: content rules, so 400.
    let (s, h, b) = upload(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        None,
        "book.epub",
        "application/epub+zip",
        b"hello text not a book",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_problem_title(&h, &b, "invalid_input");
    // PDF bytes (no PDF handler): unknown, 400.
    let (s, _, _) = upload(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        None,
        "book.pdf",
        "application/pdf",
        b"%PDF-1.4 fake",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Nothing indexed: library still empty.
    let (s, _, body) = crate::test_support::get_with_cookie(
        fx.app.clone(),
        "/api/v1/books",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()["total"],
        0
    );
    // Real MOBI bytes under an epub name import as mobi (content wins).
    let mobi = real_mobi_bytes();
    let (s, _, b) = upload(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        None,
        "book.epub",
        "application/epub+zip",
        &mobi,
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    assert!(
        fx.lib.join("book.mobi").exists(),
        "stored with sniffed extension"
    );
}

#[tokio::test]
async fn upload_oversize_413() {
    let fx = upload_fixture().await;
    let app = app_with(&fx._dir, &fx.db, 1024, None);
    let bytes = real_epub_bytes("Too Big", "Big Author");
    assert!(bytes.len() > 1024);
    let (s, h, b) = upload(
        app.clone(),
        Some(&fx.alice_cookie),
        None,
        "big.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert_problem_title(&h, &b, "payload_too_large");
    // Quarantine swept, nothing indexed.
    assert!(
        crate::upload_validate::quarantine_dir(fx._dir.path())
            .read_dir()
            .map(|mut d| d.next().is_none())
            .unwrap_or(true)
    );
    let (s, _, body) =
        crate::test_support::get_with_cookie(app, "/api/v1/books", Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()["total"],
        0
    );
}

#[tokio::test]
async fn upload_traversal_never_escapes() {
    let fx = upload_fixture().await;
    let bytes = real_epub_bytes("Traversal", "Trav Author");
    let (s, _, b) = upload(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        None,
        "../../evil.epub",
        "text/plain",
        &bytes,
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    // Inside the collection as a flat sanitized name...
    assert!(fx.lib.join("evil.epub").exists());
    // ...and nothing outside (parent of lib, tmp parent, cwd).
    assert!(
        !fx._dir.path().join("evil.epub").exists(),
        "must not escape into data_dir"
    );
    assert!(
        !fx._dir.path().parent().unwrap().join("evil.epub").exists(),
        "must not escape above data_dir"
    );
}

#[tokio::test]
async fn upload_zip_bomb_rejected() {
    let fx = upload_fixture().await;
    let bytes = bomb_epub_bytes();
    let (s, h, b) = upload(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        None,
        "bomb.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "{}",
        String::from_utf8_lossy(&b)
    );
    assert_problem_title(&h, &b, "invalid_input");
    let (s, _, body) = crate::test_support::get_with_cookie(
        fx.app.clone(),
        "/api/v1/books",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()["total"],
        0
    );
}

#[tokio::test]
async fn upload_unauth_and_readonly_scope_401_identical() {
    let fx = upload_fixture().await;
    let bytes = real_epub_bytes("Needs Auth", "Auth Author");
    let (s1, h1, b1) = upload(
        fx.app.clone(),
        None,
        None,
        "x.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s1, StatusCode::UNAUTHORIZED);
    // Read-scoped token (alice is the user row for token seed: use
    // alice id via direct lookup).
    let alice_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'alice'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let (_row, read_token) = seed_token(&fx.db, alice_id, "[\"read\"]", None).await;
    let (s2, h2, b2) = upload(
        fx.app.clone(),
        None,
        Some(&read_token),
        "x.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s2, StatusCode::UNAUTHORIZED);
    assert_eq!(
        b1, b2,
        "read-only token must be byte-identical to unauthenticated"
    );
    assert_problem_title(&h1, &b1, "unauthenticated");
    assert_problem_title(&h2, &b2, "unauthenticated");
    // Write-scoped token works (proves the 401 is scope, not state;
    // a bearer needs both `read` (to authenticate) and `write`).
    let (_row, write_token) = seed_token(&fx.db, alice_id, "[\"read\",\"write\"]", None).await;
    let (s3, _, b3) = upload(
        fx.app.clone(),
        None,
        Some(&write_token),
        "x.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s3, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b3));
}

#[tokio::test]
async fn upload_destination_404_no_oracle() {
    let (dir, db, app) = db_app(true).await;
    let (alice, bob, _admin) = seed_library_users(&db).await;
    let bob_lib = dir.path().join("bob-lib");
    let alice_lib = dir.path().join("alice-lib");
    std::fs::create_dir_all(&bob_lib).unwrap();
    std::fs::create_dir_all(&alice_lib).unwrap();
    let bob_coll = db
        .create_collection(
            "bob-managed",
            bob_lib.to_str().unwrap(),
            lgl_core::CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(bob_coll.id, bob.id, "write", Some("test"))
        .await
        .unwrap();
    let alice_coll = db
        .create_collection(
            "alice-managed",
            alice_lib.to_str().unwrap(),
            lgl_core::CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(alice_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    let (alice_cookie, _bob_cookie) = alice_bob_cookies(app.clone()).await;
    let bytes = real_epub_bytes("Dest", "Dest Author");
    // Invisible (bob's) destination as alice → 404.
    let app_invis = app_with(
        &dir,
        &db,
        crate::config::default_max_upload_bytes(),
        Some("bob-managed".to_string()),
    );
    let (s1, h1, b1) = upload(
        app_invis,
        Some(&alice_cookie),
        None,
        "x.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    // Nonexistent destination → byte-identical 404.
    let app_missing = app_with(
        &dir,
        &db,
        crate::config::default_max_upload_bytes(),
        Some("no-such-collection".to_string()),
    );
    let (s2, h2, b2) = upload(
        app_missing,
        Some(&alice_cookie),
        None,
        "x.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(
        b1, b2,
        "invisible and nonexistent destinations must be byte-identical"
    );
    assert_problem_title(&h1, &b1, "not_found");
    assert_problem_title(&h2, &b2, "not_found");
    // Visible-but-readonly destination → 400 (existence is already
    // revealed by the collections list, so no oracle).
    db.grant_access(bob_coll.id, alice.id, "read", Some("test"))
        .await
        .unwrap();
    let app_ro = app_with(
        &dir,
        &db,
        crate::config::default_max_upload_bytes(),
        Some("bob-managed".to_string()),
    );
    let (s3, _, _) = upload(
        app_ro,
        Some(&alice_cookie),
        None,
        "x.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s3, StatusCode::BAD_REQUEST);
    // No writable managed destination → 400 (bob has only his own;
    // alice with a different uploads pin still sees her own above).
    // Drop alice's grant: now alice has read-only on bob's and
    // nothing writable → with uploads_collection=None, 400.
    db.revoke_access(bob_coll.id, alice.id).await.unwrap();
    db.revoke_access(alice_coll.id, alice.id).await.unwrap();
    let app_none = app_with(&dir, &db, crate::config::default_max_upload_bytes(), None);
    let (s4, _, _) = upload(
        app_none,
        Some(&alice_cookie),
        None,
        "x.epub",
        "application/epub+zip",
        &bytes,
    )
    .await;
    assert_eq!(s4, StatusCode::BAD_REQUEST);
}
