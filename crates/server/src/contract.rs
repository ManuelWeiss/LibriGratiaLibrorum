//! API contract tests over the served OpenAPI spec (Phase 3 hardening).
//!
//! The contract is the *served* `GET /openapi.json` (fetched through the
//! live router at test time, never a hand-copied copy). Every operation
//! in the spec's `paths` must be covered by a contract test — enforced by
//! [`CONTRACT_MAP`] + `spec_coverage_every_path_has_a_contract_test`,
//! which fails both when a spec operation has no map entry (new route
//! without a test) and when a map entry is stale (route removed).
//! Adding a route to `ApiDoc` without adding a map entry + test is
//! therefore a compile-green but test-red change, by design.
//!
//! Beyond coverage: every operation's happy path is schema-validated
//! against the spec's own schemas (`jsonschema` validator, built
//! `.offline()` from the served components), every error is asserted to
//! be `application/problem+json` with the RFC 9457 shape and *also*
//! schema-validated against the served `ProblemDetails`, and the
//! returned status must be one the spec declares for that operation
//! (so a handler cannot silently start answering with a status the
//! spec never promised).
//!
//! Non-JSON operations are asserted by the headers/bytes the spec
//! promises rather than by JSON schema (documented at each site):
//! downloads/covers are binary streams, OPDS feeds are Atom XML, and
//! `/api/v1/events` is `text/event-stream`.
//!
//! ## Spec-encoding notes (behaviour/spec decisions, tightened)
//!
//! Media-type labels now say exactly what the server serves (the
//! tightening slice — the served behaviour is unchanged, the spec was
//! made precise): `ProblemDetails` errors are `application/problem+json`
//! (RFC 9457, plan section 8); OPDS 200s are
//! `application/atom+xml; charset=utf-8`; `/api/v1/events` 200 is
//! `text/event-stream`; `/opds/opensearch.xml` 200 is
//! `application/opensearchdescription+xml`; downloads declare all three
//! sniffed types (`application/epub+zip`,
//! `application/x-mobipocket-ebook`, `application/octet-stream`) with an
//! example; covers declare `image/png` with an example. The suite
//! asserts both the served `Content-Type` header and the spec's content
//! keys (`spec_media_types_are_accurate`).
//!
//! Remaining gaps that cannot be expressed in utoipa/OpenAPI and stay
//! documented here (the server behaviour is contractual):
//! - Binary bodies still carry the `Vec<u8>` placeholder schema
//!   (`array<integer>`) under the now-accurate content types; there is no
//!   utoipa spelling for `type: string, format: binary`.
//! - Wrong-method 405s (`method_not_allowed` `problem+json`) are
//!   served for every spec path but not declared in the spec.
//! - `POST /api/v1/auth/login` accepts unknown JSON fields (ignores
//!   them) while the shelf/patch/bulk DTOs reject them; the spec
//!   encodes `additionalProperties: false` only for the latter.
//! - Oversized JSON bodies map to 400 `invalid_input` (the handlers
//!   collapse Axum's 413 `PayloadTooLarge` into the uniform JSON
//!   rejection), so the suite expects 400, never 413/500/HTML.
//!
//! The two documented served routes that live outside the spec (the
//! spec endpoint `/openapi.json` itself and the embedded SPA fallback
//! `/`) are covered by `openapi_spec_contract` and by the
//! non-spec-routes section of `served_routes_match_spec`.
//!
//! ## Fixtures
//!
//! Two-user alice/bob (+admin) fixtures mirror `app::tests`: private
//! collections with real on-disk files (downloads stream from the
//! opened fd), a content-addressed cover cache, shared-author books
//! for facet post-filter assertions, and tokens/sessions created
//! through the same `lgl-auth`/storage APIs the product uses.
//!
//! ## Mutation proof
//!
//! `mutation_breakage_turns_suite_red` is a deliberate, revert-able
//! canary: it temporarily rewrites a served DTO field name and proves
//! the schema assertions bite (see docs/STATUS.md transcript). The
//! healthy suite asserts the same fields without the rewrite.

use crate::app::{ApiDoc, AppState, build_router};
use axum::extract::connect_info::MockConnectInfo;
use axum::{
    Router,
    body::to_bytes,
    http::{HeaderMap, StatusCode, header},
};
use lgl_core::CollectionMode;
use std::net::SocketAddr;
use tower::ServiceExt;
use utoipa::OpenApi;

const NONEXISTENT_UUID: &str = "00000000-0000-7000-8000-000000000000";

/// Explicit route → contract-test map. `(method, spec path, test fn in
/// this file)`. Every entry of the served spec's `paths` must appear
/// here (enforced by the coverage test); new routes must add both a
/// map entry and a real test. The test names must match the
/// `#[tokio::test]` functions below.
const CONTRACT_MAP: &[(&str, &str, &str)] = &[
    ("get", "/healthz", "healthz_contract"),
    ("get", "/readyz", "readyz_contract"),
    ("post", "/api/v1/auth/login", "login_contract"),
    ("post", "/api/v1/auth/logout", "logout_contract"),
    ("get", "/api/v1/auth/me", "me_contract"),
    ("get", "/api/v1/collections", "collections_contract"),
    ("get", "/api/v1/books", "books_list_contract"),
    ("get", "/api/v1/books/{uuid}", "book_detail_contract"),
    ("patch", "/api/v1/books/{uuid}", "book_patch_contract"),
    ("get", "/api/v1/books/{uuid}/cover", "cover_contract"),
    (
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/download",
        "download_contract",
    ),
    ("get", "/api/v1/books/missing", "missing_contract"),
    ("get", "/api/v1/duplicates", "duplicates_contract"),
    ("get", "/api/v1/search", "search_contract"),
    ("get", "/api/v1/shelves", "shelves_contract"),
    ("post", "/api/v1/shelves", "shelves_contract"),
    ("get", "/api/v1/shelves/{uuid}", "shelves_contract"),
    ("delete", "/api/v1/shelves/{uuid}", "shelves_contract"),
    ("post", "/api/v1/shelves/{uuid}/books", "shelves_contract"),
    (
        "post",
        "/api/v1/shelves/{uuid}/books/batch",
        "shelf_books_batch_contract",
    ),
    (
        "delete",
        "/api/v1/shelves/{uuid}/books/{book_uuid}",
        "shelves_contract",
    ),
    ("post", "/api/v1/books/bulk-edit", "bulk_edit_contract"),
    ("post", "/api/v1/books/merge", "merge_contract"),
    ("post", "/api/v1/books/{uuid}/split", "split_contract"),
    ("get", "/opds", "opds_navigation_contract"),
    ("get", "/opds/opensearch.xml", "opds_opensearch_contract"),
    (
        "get",
        "/opds/collections/{uuid}",
        "opds_acquisition_contract",
    ),
    ("get", "/api/v1/events", "events_contract"),
];

// ---- client helpers (same shape as `app::tests`) ----

type Resp = (StatusCode, HeaderMap, Vec<u8>);

async fn send(
    app: Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
    body: Option<&str>,
) -> Resp {
    let mut b = axum::http::Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(t) = bearer {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    let wire = body.map_or_else(axum::body::Body::empty, |s| {
        axum::body::Body::from(s.to_string())
    });
    let res = app.oneshot(b.body(wire).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

async fn send_with_raw_auth(
    app: Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    authorization: Option<&str>,
    body: Option<&str>,
) -> Resp {
    let mut b = axum::http::Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(a) = authorization {
        b = b.header(header::AUTHORIZATION, a);
    }
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    let wire = body.map_or_else(axum::body::Body::empty, |s| {
        axum::body::Body::from(s.to_string())
    });
    let res = app.oneshot(b.body(wire).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

async fn get(app: Router, uri: &str) -> Resp {
    send(app, "GET", uri, None, None, None).await
}

async fn get_with_cookie(app: Router, uri: &str, cookie: Option<&str>) -> Resp {
    send(app, "GET", uri, cookie, None, None).await
}

fn content_type(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

// ---- spec access helpers (always from the *served* spec) ----

/// Fetch the served spec through the live router. The contract must
/// never validate against a hand-copied spec: this is the same bytes a
/// client would get from `GET /openapi.json`.
async fn served_spec(app: Router) -> serde_json::Value {
    let (status, headers, body) = get(app, "/openapi.json").await;
    assert_eq!(status, StatusCode::OK, "served spec must be 200");
    assert_eq!(content_type(&headers).as_deref(), Some("application/json"));
    let spec: serde_json::Value =
        serde_json::from_slice(&body).expect("served spec must be valid JSON");
    assert!(
        spec["openapi"]
            .as_str()
            .is_some_and(|v| v.starts_with("3.1")),
        "served spec is OpenAPI 3.1, got {:?}",
        spec["openapi"]
    );
    spec
}

fn spec_operation<'a>(
    spec: &'a serde_json::Value,
    method: &str,
    path: &str,
) -> &'a serde_json::Value {
    let entry = &spec["paths"][path][method];
    assert!(
        entry.is_object(),
        "spec must declare {method} {path}: {entry}"
    );
    entry
}

/// The status the handler answered must be one the spec declares for
/// the operation. (405s are deliberately *not* declared and are
/// asserted separately without this helper.)
fn assert_declared_status(spec: &serde_json::Value, method: &str, path: &str, status: StatusCode) {
    let op = spec_operation(spec, method, path);
    let key = status.as_u16().to_string();
    assert!(
        op["responses"][&key].is_object(),
        "spec must declare {status} for {method} {path}, got responses {:?}",
        op["responses"]
    );
}

/// Build an offline JSON-Schema validator for a schema fragment taken
/// from the served spec. The fragment's `#/components/schemas/...`
/// pointers resolve against the served components embedded alongside
/// it (no network, no ambient files).
fn validator_for_fragment(
    spec: &serde_json::Value,
    fragment: &serde_json::Value,
    context: &str,
) -> jsonschema::Validator {
    let root = serde_json::json!({"components": spec["components"], "allOf": [fragment]});
    jsonschema::options()
        .offline()
        .build(&root)
        .unwrap_or_else(|e| panic!("validator for {context} must build from served spec: {e}"))
}

fn assert_valid_named_schema(
    spec: &serde_json::Value,
    schema_name: &str,
    instance: &serde_json::Value,
) {
    let fragment = &spec["components"]["schemas"][schema_name];
    assert!(
        fragment.is_object(),
        "spec must define schema {schema_name}"
    );
    let validator = validator_for_fragment(spec, fragment, &format!("schema {schema_name}"));
    let errors: Vec<String> = validator
        .iter_errors(instance)
        .map(|e| e.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "body must validate against #{schema_name}: {errors:?}; instance={instance}"
    );
}

/// Validate a whole response body against the schema the spec declares
/// for (method, path, status). The media lookup prefers
/// `application/json` (utoipa's default label); non-JSON bodies
/// (binary/XML/SSE/204-empty) are asserted by their own helpers, never
/// here — except ProblemDetails, which is always JSON.
fn assert_valid_response_body(
    spec: &serde_json::Value,
    method: &str,
    path: &str,
    status: StatusCode,
    body: &[u8],
) {
    assert_declared_status(spec, method, path, status);
    let op = spec_operation(spec, method, path);
    let key = status.as_u16().to_string();
    let content = &op["responses"][&key]["content"];
    assert!(
        content.is_object(),
        "spec must declare a body for {method} {path} {status}"
    );
    let schema = if content.get("application/json").is_some() {
        &content["application/json"]["schema"]
    } else {
        let m = content
            .as_object()
            .unwrap()
            .values()
            .next()
            .expect("spec content has a media type");
        &m["schema"]
    };
    let instance: serde_json::Value = serde_json::from_slice(body)
        .unwrap_or_else(|_| panic!("{method} {path} {status} body must be JSON"));
    let validator = validator_for_fragment(spec, schema, &format!("{method} {path} {status}"));
    let errors: Vec<String> = validator
        .iter_errors(&instance)
        .map(|e| e.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "{method} {path} {status} body must validate against served schema: {errors:?}; instance={instance}"
    );
}

/// Assert the RFC 9457 error shape *and* schema validity: exact
/// `application/problem+json` content type, `type`/`title`/`status`/
/// `detail` present (and schema-valid against the served
/// `ProblemDetails`), non-empty strings, and `status` echoing the
/// HTTP status. Returns the parsed body for further assertions.
fn assert_problem(
    spec: &serde_json::Value,
    headers: &HeaderMap,
    body: &[u8],
    expected: StatusCode,
) -> serde_json::Value {
    assert_eq!(
        content_type(headers).as_deref(),
        Some("application/problem+json"),
        "errors must be application/problem+json, got {:?}",
        content_type(headers)
    );
    let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_else(|_| {
        panic!(
            "error body must be JSON: {:?}",
            String::from_utf8_lossy(body)
        )
    });
    for field in ["type", "title", "status", "detail"] {
        assert!(
            v.get(field).is_some(),
            "problem body must carry {field}: {v}"
        );
    }
    assert_eq!(
        v["status"],
        serde_json::json!(expected.as_u16()),
        "problem status must echo the HTTP status: {v}"
    );
    for field in ["type", "title", "detail"] {
        assert!(
            v[field].as_str().is_some_and(|s| !s.is_empty()),
            "problem {field} must be a non-empty string: {v}"
        );
    }
    assert_valid_named_schema(spec, "ProblemDetails", &v);
    assert_security_headers(headers);
    v
}

fn assert_security_headers(headers: &HeaderMap) {
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        headers.get("referrer-policy").and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
    let csp = headers
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        csp.contains("frame-ancestors 'none'"),
        "CSP must contain frame-ancestors 'none', got {csp:?}"
    );
}

// ---- fixtures ----

fn temp_app() -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    let app = build_router(AppState::new(dir.path().to_path_buf()));
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    (dir, app)
}

async fn db_app(https_enforced: bool) -> (tempfile::TempDir, lgl_storage::Db, Router) {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let state = AppState::with_db(dir.path().to_path_buf(), db.clone(), https_enforced);
    let app = build_router(state);
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    (dir, db, app)
}

async fn seed_user(
    db: &lgl_storage::Db,
    username: &str,
    password: &str,
    role: &str,
) -> lgl_storage::UserRow {
    let hash = lgl_auth::hash_password(password).unwrap();
    db.create_user(username, None, &hash, role).await.unwrap()
}

fn cookie_from(headers: &HeaderMap) -> String {
    headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn login_ok(app: Router, username: &str, password: &str) -> (HeaderMap, Vec<u8>) {
    let body = serde_json::json!({"username": username, "password": password}).to_string();
    let (status, headers, resp) =
        send(app, "POST", "/api/v1/auth/login", None, None, Some(&body)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "login ok: {:?}",
        String::from_utf8_lossy(&resp)
    );
    (headers, resp)
}

fn epub_bytes() -> Vec<u8> {
    let mut v = vec![0x50, 0x4B, 0x03, 0x04];
    v.extend_from_slice(b"epub-bytes-here");
    v.resize(2048, 0xAB);
    v
}

fn png_bytes() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(b"fake-png-cover-data");
    v
}

struct Fx {
    _dir: tempfile::TempDir,
    db: lgl_storage::Db,
    app: Router,
    alice_cookie: String,
    bob_cookie: String,
    alice_book_uuid: String,
    bob_book_uuid: String,
    alice_book_id: i64,
    bob_file_id: i64,
    alice_file_id: i64,
    bob_coll_uuid: String,
}

/// Two-user fixture: alice writes `alice-priv`, bob reads `bob-priv`,
/// both books share author `Zed Author` and match `q=Zebra` (facet
/// post-filter assertions). Bob's book has a real on-disk file plus a
/// content-addressed cover cache entry.
async fn fixture() -> Fx {
    let (dir, db, app) = db_app(true).await;
    let alice = seed_user(&db, "alice", "alice-password-123", "user").await;
    let bob = seed_user(&db, "bob", "bob-password-123", "user").await;
    seed_user(&db, "admin", "admin-password-123", "admin").await;
    let alice_root = dir.path().join("lib-alice");
    let bob_root = dir.path().join("lib-bob");
    std::fs::create_dir_all(&alice_root).unwrap();
    std::fs::create_dir_all(&bob_root).unwrap();
    let alice_coll = db
        .create_collection(
            "alice-priv",
            alice_root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    let bob_coll = db
        .create_collection(
            "bob-priv",
            bob_root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(alice_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    db.grant_access(bob_coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();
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
        let bytes = epub_bytes();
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

    let (alice_book, alice_file) = add_book(
        &db,
        "Alice Zebra",
        alice_coll.id,
        "alice.epub",
        &alice_root,
        zed,
    )
    .await;
    let (bob_book, bob_file) =
        add_book(&db, "Bob Zebra", bob_coll.id, "bob.epub", &bob_root, zed).await;
    // Bob's cover from his own file (content-addressed cache).
    let cache_dir = dir.path().join("cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    let cover_name = "b".repeat(64) + ".png";
    std::fs::write(cache_dir.join(&cover_name), png_bytes()).unwrap();
    db.upsert_asset(bob_book.id, "cover", "orig", &cover_name, Some(bob_file.id))
        .await
        .unwrap();

    let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let alice_cookie = cookie_from(&ah);
    let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
    let bob_cookie = cookie_from(&bh);
    Fx {
        _dir: dir,
        db,
        app,
        alice_cookie,
        bob_cookie,
        alice_book_uuid: alice_book.uuid,
        bob_book_uuid: bob_book.uuid,
        alice_book_id: alice_book.id,
        bob_file_id: bob_file.id,
        alice_file_id: alice_file.id,
        bob_coll_uuid: bob_coll.uuid,
    }
}

async fn seed_token(
    db: &lgl_storage::Db,
    user_id: i64,
    scopes: &str,
    expires_at: Option<&str>,
) -> (lgl_storage::TokenRow, String) {
    let (presented, prefix, token_hash) = lgl_auth::mint_token();
    let row = db
        .create_token(user_id, "test", &prefix, &token_hash, scopes, expires_at)
        .await
        .unwrap();
    (row, presented)
}

// ================= per-operation contract tests =================

#[tokio::test]
async fn healthz_contract() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    let (status, headers, body) = get(app, "/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type(&headers).as_deref(), Some("application/json"));
    assert_valid_response_body(&spec, "get", "/healthz", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["status"], "ok");
    assert_security_headers(&headers);
}

#[tokio::test]
async fn readyz_contract() {
    // Ready: real db on disk → 200 Health (schema-valid).
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("db.sqlite");
    let db = lgl_storage::Db::open(&db_path).await.unwrap();
    db.checkpoint().await.unwrap();
    drop(db);
    let app = build_router(AppState::new(dir.path().to_path_buf()));
    let spec = served_spec(app.clone()).await;
    let (status, _, body) = get(app, "/readyz").await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/readyz", status, &body);
    // Not ready: no db → 503 ProblemDetails (schema-valid).
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    let (status, headers, body) = get(app, "/readyz").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let v = assert_problem(&spec, &headers, &body, status);
    assert_eq!(v["title"], "database_unavailable");
}

#[tokio::test]
async fn login_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Happy path: 200 CurrentUser (schema-valid) + session cookie.
    let body =
        serde_json::json!({"username": "alice", "password": "alice-password-123"}).to_string();
    let (status, headers, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type(&headers).as_deref(), Some("application/json"));
    assert_valid_response_body(&spec, "post", "/api/v1/auth/login", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["username"], "alice");
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    for flag in [
        "lgl_session=",
        "HttpOnly",
        "SameSite=Lax",
        "Path=/",
        "Secure",
    ] {
        assert!(
            set_cookie.contains(flag),
            "cookie must carry {flag}: {set_cookie}"
        );
    }
    // Failure: 401 ProblemDetails (wrong password). Byte-identity across
    // failure reasons is asserted in
    // `authz_unauthenticated_identical_across_failure_reasons`.
    let body = serde_json::json!({"username": "alice", "password": "wrong-horse-123"}).to_string();
    let (status, headers, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &headers, &resp, status);
    assert_eq!(v["title"], "invalid_credentials");
    assert!(headers.get(header::SET_COOKIE).is_none());
    // Negative shape: malformed JSON is 400 problem+json (see also
    // `negative_shapes_return_problem_json`).
    let (status, headers, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some("not-json"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &headers, &resp, status);
    assert_eq!(v["title"], "invalid_input");
    // Rate limit: 429 after the configured failures. Uses a fresh app
    // (fresh limiter) — the wrong-password failure above already
    // counts against this fixture's limiter.
    let (_d, fresh_db, fresh_app) = db_app(true).await;
    seed_user(&fresh_db, "alice", "alice-password-123", "user").await;
    let wrong = serde_json::json!({"username": "alice", "password": "wrong-horse-123"}).to_string();
    for _ in 0..5 {
        let (s, _, _) = send(
            fresh_app.clone(),
            "POST",
            "/api/v1/auth/login",
            None,
            None,
            Some(&wrong),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let (s, h, b) = send(
        fresh_app,
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some(&wrong),
    )
    .await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "rate_limited");
    assert!(h.get(header::RETRY_AFTER).is_some(), "Retry-After present");
}

#[tokio::test]
async fn logout_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // 204 + cleared cookie, empty body.
    let (status, headers, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/logout",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "post", "/api/v1/auth/logout", status);
    assert!(body.is_empty(), "204 carries no body");
    let cleared = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap();
    assert!(cleared.contains("Max-Age=0"), "cleared cookie: {cleared}");
    // The session is gone: /me is now 401.
    let (s, h, b) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/me", Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
    // Unauthenticated logout is 401.
    let (s, h, b) = send(fx.app, "POST", "/api/v1/auth/logout", None, None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
}

#[tokio::test]
async fn me_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, headers, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/me", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/auth/me", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["username"], "alice");
    assert_eq!(v["role"], "user");
    assert_security_headers(&headers);
    // Bearer happy path (see `download_contract` for the full matrix).
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let (_, token) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
    let (status, _, body) = send(
        fx.app.clone(),
        "GET",
        "/api/v1/auth/me",
        None,
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/auth/me", status, &body);
    // Unauthenticated is 401, never a redirect.
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/auth/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    assert!(h.get(header::LOCATION).is_none(), "never redirect");
}

#[tokio::test]
async fn collections_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/collections",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/collections", status, &body);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let arr = cols.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "alice-priv");
    assert_eq!(arr[0]["level"], "write");
    assert_eq!(arr[0]["book_count"], 1);
    assert!(
        arr[0].get("root_path").is_none(),
        "server filesystem root is never exposed: {arr:?}"
    );
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/collections", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
}

#[tokio::test]
async fn books_list_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/books", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["title"], "Alice Zebra");
    // Filename fallback: basename of the first readable present file.
    assert_eq!(v["items"][0]["file_name"], "alice.epub");
    assert_eq!(v["limit"], 50);
    assert_eq!(v["offset"], 0);
    // Pagination echoes requested limit/offset exactly.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books?limit=1&offset=0",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books", s, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["limit"], 1);
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/books", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn book_detail_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!("/api/v1/books/{}", fx.bob_book_uuid);
    let (status, _, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books/{uuid}", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["uuid"], fx.bob_book_uuid);
    assert_eq!(v["title"], "Bob Zebra");
    assert_eq!(v["authors"], "Zed Author");
    assert_eq!(v["tags"], serde_json::json!([]));
    assert_eq!(v["identifiers"], serde_json::json!({}));
    assert_eq!(v["file_name"], "bob.epub");
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    assert_eq!(v["files"][0]["filename"], "bob.epub");
    assert!(v.get("files").is_some());
    // Invisible and nonexistent are the identical 404 (deep comparison
    // lives in `authz_not_found_identical_invisible_vs_nonexistent`).
    let inv = format!("/api/v1/books/{}", fx.alice_book_uuid);
    let (s, h, b) = get_with_cookie(fx.app.clone(), &inv, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_found");
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, &uri, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn book_patch_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!("/api/v1/books/{}", fx.alice_book_uuid);
    // Alice owns her collection with write: 200 BookDetailDto-valid.
    let body = serde_json::json!({"title": "Alice Zebra Revised", "language": "de"}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "patch", "/api/v1/books/{uuid}", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["title"], "Alice Zebra Revised");
    assert_eq!(v["language"], "de");
    assert_eq!(v["file_name"], "alice.epub");
    // Relation edit (authors/tags/identifiers full replacement) is
    // schema-valid and round-trips through the detail response.
    let body = serde_json::json!({
        "authors": ["Contract Author"],
        "tags": ["contract-tag"],
        "identifiers": {"isbn": "978-contract-1"}
    })
    .to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "patch", "/api/v1/books/{uuid}", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["authors"], "Contract Author");
    assert_eq!(v["tags"], serde_json::json!(["contract-tag"]));
    assert_eq!(v["identifiers"]["isbn"], "978-contract-1");
    // Clearing relations (empty list/map) empties the detail fields.
    let body = serde_json::json!({"authors": [], "tags": [], "identifiers": {}}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "patch", "/api/v1/books/{uuid}", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert!(v["authors"].is_null(), "cleared authors: {v}");
    assert_eq!(v["tags"], serde_json::json!([]));
    assert_eq!(v["identifiers"], serde_json::json!({}));
    // Visible but read-only (bob holds read only): 403 forbidden.
    let body = serde_json::json!({"title": "Bob Edit"}).to_string();
    let (status, headers, resp) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.bob_book_uuid),
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let v = assert_problem(&spec, &headers, &resp, status);
    assert_eq!(v["title"], "forbidden");
    // Unknown field: 400 (and wrong-typed/empty relations: 400 too).
    for body in [
        serde_json::json!({"bogus_field": "X"}).to_string(),
        serde_json::json!({"authors": "X"}).to_string(),
        serde_json::json!({"authors": [" "]}).to_string(),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            "PATCH",
            &uri,
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }
    // Calibre-locked title: 422 locked_field (fixture locks via SQL,
    // exactly like `app::tests`).
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["title"]"#)
        .bind(fx.alice_book_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"title": "Nope"}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "locked_field");
    // Calibre-locked relation: same generic 422.
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["tags"]"#)
        .bind(fx.alice_book_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"tags": ["locked-contract-tag"]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "locked_field");
    // Unauthenticated is 401.
    let body = serde_json::json!({"title": "X"}).to_string();
    let (s, h, b) = send(fx.app, "PATCH", &uri, None, None, Some(&body)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn download_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!(
        "/api/v1/books/{}/files/{}/download",
        fx.bob_book_uuid, fx.bob_file_id
    );
    let (status, headers, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(
        &spec,
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/download",
        status,
    );
    // Binary surface: no JSON schema (content types are tightened;
    // the Vec<u8> placeholder schema remains — see module docs).
    // MIME is sniffed from content, disposition derived.
    assert_eq!(
        content_type(&headers).as_deref(),
        Some("application/epub+zip")
    );
    assert_eq!(
        headers
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"bob.epub\"")
    );
    assert_eq!(
        headers.get("content-length").and_then(|v| v.to_str().ok()),
        Some(epub_bytes().len().to_string().as_str())
    );
    assert_eq!(body, epub_bytes());
    assert_security_headers(&headers);
    // Cross-user download is the identical 404 as detail.
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.alice_book_uuid, fx.alice_file_id
        ),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        b, detail_404,
        "download denial byte-identical to detail 404"
    );
    assert_problem(&spec, &h, &b, s);
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, &uri, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn cover_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!("/api/v1/books/{}/cover", fx.bob_book_uuid);
    let (status, headers, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/api/v1/books/{uuid}/cover", status);
    assert_eq!(content_type(&headers).as_deref(), Some("image/png"));
    assert_eq!(body, png_bytes());
    assert_security_headers(&headers);
    // Coverless/invisible book: identical 404.
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_found");
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, &uri, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn search_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Zebra",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/search", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["title"], "Alice Zebra");
    assert_eq!(v["items"][0]["file_name"], "alice.epub");
    assert_eq!(v["facets"]["authors"][0]["count"], 1);
    // Missing/empty/oversized q are 400 problem+json.
    for uri in [
        "/api/v1/search",
        "/api/v1/search?q=",
        "/api/v1/search?q=%20%20",
        &format!("/api/v1/search?q={}", "x".repeat(501)),
    ] {
        let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/search?q=Zebra", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn missing_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Seed one missing file in bob's collection (sole file of its
    // book, so it is invisible to the book list and visible here).
    let bob_coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'bob-priv'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let missing_book = fx
        .db
        .insert_book("Bob Missing", "bob missing", None, None, None, None, None)
        .await
        .unwrap();
    let missing_file = fx
        .db
        .insert_file(
            missing_book.id,
            bob_coll_id,
            "gone.epub",
            "gone.epub",
            "epub",
            10,
            1,
            "fp-gone",
            None,
        )
        .await
        .unwrap();
    fx.db.mark_missing(&[missing_file.id]).await.unwrap();

    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books/missing",
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books/missing", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["title"], "Bob Missing");
    // Alice sees none; unauthenticated is 401.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books/missing",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books/missing", s, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 0);
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/books/missing", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn duplicates_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Two bob books sharing a content hash; invisible to alice.
    let bob_coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'bob-priv'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    for title in ["Bob Dup One", "Bob Dup Two"] {
        let book = fx
            .db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
        let raw = format!("{}.epub", book.uuid);
        fx.db
            .insert_file(
                book.id,
                bob_coll_id,
                &raw,
                &raw,
                "epub",
                10,
                1,
                &format!("fp-{title}"),
                Some("hash-bob-dup"),
            )
            .await
            .unwrap();
    }
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/duplicates", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    // Alice sees no group; unauthenticated is 401.
    let (s, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/duplicates", s, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 0);
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/duplicates", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn shelves_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Unauthenticated is 401 everywhere (spot-check GET list + POST).
    let (s, h, b) = get_with_cookie(fx.app.clone(), "/api/v1/shelves", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
    // Create: 201 ShelfDto-valid.
    let body = serde_json::json!({"name": "Favorites"}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/shelves",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_valid_response_body(&spec, "post", "/api/v1/shelves", status, &resp);
    let shelf: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    let shelf_uuid = shelf["uuid"].as_str().unwrap().to_string();
    assert_eq!(shelf["book_count"], 0);
    // List: 200 array ShelfDto-valid.
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/shelves", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/shelves", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    // Detail: 200 ShelfDetailDto-valid, empty.
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/shelves/{uuid}", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["book_count"], 0);
    assert!(v["books"].as_array().unwrap().is_empty());
    // Add: 204, then detail shows the book.
    let body = serde_json::json!({"book_uuid": fx.alice_book_uuid}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/shelves/{shelf_uuid}/books"),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books", status);
    assert!(resp.is_empty());
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/shelves/{uuid}", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["book_count"], 1);
    assert_eq!(v["books"][0]["uuid"], fx.alice_book_uuid);
    assert_eq!(v["books"][0]["file_name"], "alice.epub");
    // Remove: 204. Delete: 204. Detail after: 404.
    let (status, _, _) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/shelves/{shelf_uuid}/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(
        &spec,
        "delete",
        "/api/v1/shelves/{uuid}/books/{book_uuid}",
        status,
    );
    let (status, _, resp) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "delete", "/api/v1/shelves/{uuid}", status);
    assert!(resp.is_empty());
    let (s, h, b) = get_with_cookie(
        fx.app,
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_found");
}

#[tokio::test]
async fn bulk_edit_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Alice owns her book with write: happy batch 200 BulkEditResponse.
    let body = serde_json::json!({
        "uuids": [fx.alice_book_uuid],
        "patch": {"language": "fr"}
    })
    .to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", "/api/v1/books/bulk-edit", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["updated"], 1);
    assert_eq!(v["uuids"][0], fx.alice_book_uuid);
    // Bulk relation patch lands on every book (verified via detail
    // re-read, since the batch response carries counts only).
    let body = serde_json::json!({
        "uuids": [fx.alice_book_uuid],
        "patch": {"authors": ["Bulk Author"], "tags": ["bulk-contract-tag"], "identifiers": {"isbn": "978-bulk-1"}}
    })
    .to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", "/api/v1/books/bulk-edit", status, &resp);
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books/{uuid}", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["authors"], "Bulk Author");
    assert_eq!(v["tags"], serde_json::json!(["bulk-contract-tag"]));
    assert_eq!(v["identifiers"]["isbn"], "978-bulk-1");
    // Any not-editable book rejects the whole batch (422, generic —
    // no uuid oracle). Deep identity is in the authz test.
    let body = serde_json::json!({
        "uuids": [fx.alice_book_uuid, fx.bob_book_uuid],
        "patch": {"language": "de"}
    })
    .to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Size/shape limits are 400.
    for bad in [
        serde_json::json!({"uuids": [], "patch": {"language": "de"}}).to_string(),
        serde_json::json!({"uuids": vec![NONEXISTENT_UUID; 101], "patch": {"language": "de"}})
            .to_string(),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&bad),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }
    // Unauthenticated is 401.
    let body = serde_json::json!({
        "uuids": [fx.alice_book_uuid],
        "patch": {"language": "fr"}
    })
    .to_string();
    let (s, h, b) = send(
        fx.app,
        "POST",
        "/api/v1/books/bulk-edit",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn merge_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // A second alice book (alice-priv is write for alice) so the merge
    // has two distinct writable books. Same title, different languages;
    // updated_at is pinned so the conflict outcome is deterministic.
    let alice_coll_id: i64 =
        sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    let second = fx
        .db
        .insert_book(
            "Alice Zebra",
            "alice zebra",
            None,
            None,
            None,
            Some("fr"),
            None,
        )
        .await
        .unwrap();
    fx.db
        .insert_file(
            second.id,
            alice_coll_id,
            "alice2.epub",
            "alice2.epub",
            "epub",
            10,
            1,
            "fp-alice-second-merge",
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE books SET language = 'en', updated_at = '2026-01-01 00:00:00' WHERE id = ?",
    )
    .bind(fx.alice_book_id)
    .execute(fx.db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE books SET updated_at = '2026-06-01 00:00:00' WHERE id = ?")
        .bind(second.id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    // Happy merge: default survivor is the first listed uuid; the
    // loser is newer, so its language wins (most-recent rule).
    let body = serde_json::json!({"book_uuids": [fx.alice_book_uuid, second.uuid]}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", "/api/v1/books/merge", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["survivor_uuid"], fx.alice_book_uuid);
    assert_eq!(v["merged_from"], serde_json::json!([second.uuid]));
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["language"], "fr", "newer loser wins the conflict: {v}");
    // The loser is hidden: the plain detail 404.
    let (status, headers, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", second.uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &headers, &body, status);
    assert_eq!(v["title"], "not_found");
    // Repeating the identical merge is the generic 422 (idempotency:
    // zero additional writes — the survivor keeps its merged state).
    let merge_body =
        serde_json::json!({"book_uuids": [fx.alice_book_uuid, second.uuid]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&merge_body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Cross-user merge is the same generic 422 (bob's book is invisible
    // to alice), and the survivor is untouched (zero writes, re-read).
    // NOTE: this needs a fresh writable book pair; the survivor above
    // is already merged, so rebuild one.
    let third = fx
        .db
        .insert_book(
            "Alice Third",
            "alice third",
            None,
            None,
            None,
            Some("en"),
            None,
        )
        .await
        .unwrap();
    fx.db
        .insert_file(
            third.id,
            alice_coll_id,
            "alice3.epub",
            "alice3.epub",
            "epub",
            10,
            1,
            "fp-alice-third-merge",
            None,
        )
        .await
        .unwrap();
    let body = serde_json::json!({"book_uuids": [third.uuid, fx.bob_book_uuid]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", third.uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["language"], "en", "rejected merge wrote nothing: {v}");
    // Shape limits are 400.
    for bad in [
        serde_json::json!({"book_uuids": []}).to_string(),
        serde_json::json!({"book_uuids": [fx.alice_book_uuid]}).to_string(),
        serde_json::json!({"book_uuids": vec![fx.alice_book_uuid.clone(); 21]}).to_string(),
        serde_json::json!({"book_uuids": [fx.alice_book_uuid, third.uuid], "into": fx.bob_book_uuid}).to_string(),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            Some(&fx.alice_cookie),
            None,
            Some(&bad),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }
    // Unauthenticated is 401.
    let body = serde_json::json!({"book_uuids": [fx.alice_book_uuid, third.uuid]}).to_string();
    let (s, h, b) = send(
        fx.app,
        "POST",
        "/api/v1/books/merge",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn split_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Give alice's book a second present file so a split leaves one.
    let alice_coll_id: i64 =
        sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    let second_file = fx
        .db
        .insert_file(
            fx.alice_book_id,
            alice_coll_id,
            "alice-extra.epub",
            "alice-extra.epub",
            "epub",
            10,
            1,
            "fp-alice-extra",
            None,
        )
        .await
        .unwrap();
    // Happy split: 200 with the new book uuid (not 204 — the caller
    // needs the new identity without an extra read).
    let body = serde_json::json!({"file_ids": [second_file.id]}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", "/api/v1/books/{uuid}/split", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["source_uuid"], fx.alice_book_uuid);
    assert_ne!(v["new_book_uuid"], fx.alice_book_uuid);
    assert_eq!(v["file_ids"], serde_json::json!([second_file.id]));
    let new_uuid = v["new_book_uuid"].as_str().unwrap().to_string();
    // The new book is readable and the source now holds one file.
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{new_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    // Splitting the last remaining file is 422 (must leave one).
    let body = serde_json::json!({"file_ids": [fx.alice_file_id]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Cross-user split is the same generic 422 (bob's book is invisible
    // to alice). Bob's book gets a second file so the remaining-file
    // rule cannot mask the authz failure.
    let bob_coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'bob-priv'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let bob_book_id: i64 = sqlx::query_scalar("SELECT id FROM books WHERE uuid = ?")
        .bind(&fx.bob_book_uuid)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let bob_second = fx
        .db
        .insert_file(
            bob_book_id,
            bob_coll_id,
            "bob-extra.epub",
            "bob-extra.epub",
            "epub",
            10,
            1,
            "fp-bob-extra",
            None,
        )
        .await
        .unwrap();
    let body = serde_json::json!({"file_ids": [bob_second.id]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.bob_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Unknown file id is the same generic 422 (no oracle).
    let body = serde_json::json!({"file_ids": [999999]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Empty list is 400; unauthenticated is 401.
    let body = serde_json::json!({"file_ids": []}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    let body = serde_json::json!({"file_ids": [second_file.id]}).to_string();
    let (s, h, b) = send(
        fx.app,
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn shelf_books_batch_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // A second alice book so the batch has two distinct visible books.
    let alice_coll_id: i64 =
        sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    let second = fx
        .db
        .insert_book("Alice Second", "alice second", None, None, None, None, None)
        .await
        .unwrap();
    fx.db
        .insert_file(
            second.id,
            alice_coll_id,
            "alice2.epub",
            "alice2.epub",
            "epub",
            10,
            1,
            "fp-alice-second",
            None,
        )
        .await
        .unwrap();

    async fn create_shelf(app: Router, cookie: &str, name: &str) -> String {
        let body = serde_json::json!({"name": name}).to_string();
        let (status, _, resp) = send(
            app,
            "POST",
            "/api/v1/shelves",
            Some(cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        serde_json::from_slice::<serde_json::Value>(&resp).unwrap()["uuid"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn shelf_books(app: Router, cookie: &str, shelf: &str) -> serde_json::Value {
        let (status, _, body) =
            get_with_cookie(app, &format!("/api/v1/shelves/{shelf}"), Some(cookie)).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_slice(&body).unwrap()
    }

    async fn batch(
        app: Router,
        cookie: Option<&str>,
        shelf: &str,
        book_uuids: serde_json::Value,
    ) -> Resp {
        let body = serde_json::json!({"book_uuids": book_uuids}).to_string();
        send(
            app,
            "POST",
            &format!("/api/v1/shelves/{shelf}/books/batch"),
            cookie,
            None,
            Some(&body),
        )
        .await
    }

    let shelf_uuid = create_shelf(fx.app.clone(), &fx.alice_cookie, "Batch Shelf").await;
    // Happy path: two visible books in one call → 204, empty body.
    // (204 carries no schema; assert the spec declares it.)
    let (status, _, resp) = batch(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        &shelf_uuid,
        serde_json::json!([fx.alice_book_uuid, second.uuid]),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", status);
    assert!(resp.is_empty(), "204 carries no body");
    let detail = shelf_books(fx.app.clone(), &fx.alice_cookie, &shelf_uuid).await;
    assert_eq!(detail["book_count"], 2);
    let added: Vec<String> = detail["books"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["uuid"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(added, vec![fx.alice_book_uuid.clone(), second.uuid.clone()]);
    // Idempotent: the same batch again (and a duplicated uuid in one
    // batch) is still 204 with no duplicate rows.
    for uuids in [
        serde_json::json!([fx.alice_book_uuid, second.uuid]),
        serde_json::json!([fx.alice_book_uuid, fx.alice_book_uuid]),
    ] {
        let (status, _, resp) =
            batch(fx.app.clone(), Some(&fx.alice_cookie), &shelf_uuid, uuids).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(resp.is_empty());
    }
    let detail = shelf_books(fx.app.clone(), &fx.alice_cookie, &shelf_uuid).await;
    assert_eq!(detail["book_count"], 2);

    // All-or-nothing: one invisible (bob's book) uuid rejects the whole
    // batch 422 with zero writes (re-read proves the good book did not
    // land either). The detail is generic — it names no uuid.
    let empty_shelf = create_shelf(fx.app.clone(), &fx.alice_cookie, "Empty Shelf").await;
    let (s, h, b) = batch(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        &empty_shelf,
        serde_json::json!([fx.alice_book_uuid, fx.bob_book_uuid]),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", s);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_addable");
    let text = String::from_utf8_lossy(&b);
    assert!(
        !text.contains(&fx.alice_book_uuid),
        "no uuid oracle: {text}"
    );
    assert!(!text.contains(&fx.bob_book_uuid), "no uuid oracle: {text}");
    let detail = shelf_books(fx.app.clone(), &fx.alice_cookie, &empty_shelf).await;
    assert_eq!(detail["book_count"], 0);
    assert!(detail["books"].as_array().unwrap().is_empty());
    // A nonexistent uuid in the batch is the identical 422 body.
    let (s2, _, b2) = batch(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        &empty_shelf,
        serde_json::json!([fx.alice_book_uuid, NONEXISTENT_UUID]),
    )
    .await;
    assert_eq!(s2, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(b, b2, "invisible vs nonexistent batch must be identical");
    let detail = shelf_books(fx.app.clone(), &fx.alice_cookie, &empty_shelf).await;
    assert_eq!(detail["book_count"], 0);

    // 404 identity: a foreign shelf and a nonexistent shelf are the
    // identical 404 (bob's batch uses a book he can see, so only the
    // shelf check can fail).
    let (s, h, b_foreign) = batch(
        fx.app.clone(),
        Some(&fx.bob_cookie),
        &shelf_uuid,
        serde_json::json!([fx.bob_book_uuid]),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", s);
    let v = assert_problem(&spec, &h, &b_foreign, s);
    assert_eq!(v["title"], "not_found");
    let (s, _, b_missing) = batch(
        fx.app.clone(),
        Some(&fx.bob_cookie),
        NONEXISTENT_UUID,
        serde_json::json!([fx.bob_book_uuid]),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        b_foreign, b_missing,
        "foreign vs nonexistent shelf must be identical"
    );

    // Size/shape limits are 400 `invalid_input` (101 entries, empty,
    // blank entry, unknown field, wrong type).
    let shelf_uri = format!("/api/v1/shelves/{shelf_uuid}/books/batch");
    let bad_bodies = [
        serde_json::json!({"book_uuids": vec![NONEXISTENT_UUID; 101]}).to_string(),
        serde_json::json!({"book_uuids": []}).to_string(),
        serde_json::json!({"book_uuids": ["  "]}).to_string(),
        serde_json::json!({"book_uuids": [fx.alice_book_uuid], "extra": 1}).to_string(),
        serde_json::json!({"book_uuids": "x"}).to_string(),
    ];
    for body in bad_bodies {
        let (s, h, b) = send(
            fx.app.clone(),
            "POST",
            &shelf_uri,
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", s);
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }

    // The served spec carries a request example for the batch body.
    let schema = &spec["components"]["schemas"]["ShelfBooksBatchRequest"];
    assert!(
        schema
            .get("example")
            .is_some_and(|e| e["book_uuids"].is_array()),
        "batch request schema must carry an example: {schema}"
    );

    // Unauthenticated is 401.
    let (s, h, b) = batch(
        fx.app,
        None,
        &shelf_uuid,
        serde_json::json!([fx.alice_book_uuid]),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", s);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn opds_navigation_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, headers, body) =
        get_with_cookie(fx.app.clone(), "/opds", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds", status);
    // Atom XML surface (spec content key is the served type — see
    // `spec_media_types_are_accurate`).
    assert_eq!(
        content_type(&headers).as_deref(),
        Some("application/atom+xml; charset=utf-8")
    );
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("alice-priv"), "alice nav: {text}");
    assert!(!text.contains("bob-priv"), "bob must not leak: {text}");
    assert!(text.contains("/opds/opensearch.xml"), "search link: {text}");
    assert_security_headers(&headers);
    // Unauthenticated is 401 problem+json WITH a Basic challenge.
    let (s, h, b) = get_with_cookie(fx.app, "/opds", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    let www = h
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(www.contains("Basic"), "WWW-Authenticate: {www}");
}

#[tokio::test]
async fn opds_acquisition_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, headers, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds/collections/{uuid}", status);
    assert_eq!(
        content_type(&headers).as_deref(),
        Some("application/atom+xml; charset=utf-8")
    );
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("Bob Zebra"), "bob feed: {text}");
    assert!(text.contains(&format!("/api/v1/books/{}/cover", fx.bob_book_uuid)));
    // Pagination (same bounds as /books; filter-before-paginate): the
    // fixture's bob collection holds one book, so the post-filter
    // total is 1 and slicing is exact. Seed a second visible book to
    // prove slicing is disjoint across pages.
    let bob_coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'bob-priv'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let second = fx
        .db
        .insert_book("Bob Second", "bob second", None, None, None, None, None)
        .await
        .unwrap();
    let raw = format!("{}.epub", second.uuid);
    fx.db
        .insert_file(
            second.id,
            bob_coll_id,
            &raw,
            &raw,
            "epub",
            10,
            1,
            "fp-bob-second",
            None,
        )
        .await
        .unwrap();
    // Default page carries both books + post-filter total 2.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds/collections/{uuid}", s);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("<opensearch:totalResults>2</opensearch:totalResults>"),
        "{text}"
    );
    assert!(
        text.contains("<opensearch:itemsPerPage>50</opensearch:itemsPerPage>"),
        "{text}"
    );
    assert!(text.contains("Bob Second"), "{text}");
    // First page of two: one entry + next link, no previous.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}?limit=1&offset=0", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("<opensearch:totalResults>2</opensearch:totalResults>"),
        "{text}"
    );
    assert!(text.contains("rel=\"next\""), "{text}");
    assert!(!text.contains("rel=\"previous\""), "{text}");
    // Title-less books fall back to the first readable file's basename
    // (never a path) in `<dc:title>`, else "Untitled".
    let untitled = fx
        .db
        .insert_book("", "", None, None, None, None, None)
        .await
        .unwrap();
    fx.db
        .insert_file(
            untitled.id,
            bob_coll_id,
            "sub/untitled-book.epub",
            "sub/untitled-book.epub",
            "epub",
            10,
            1,
            "fp-bob-untitled",
            None,
        )
        .await
        .unwrap();
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds/collections/{uuid}", s);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("<dc:title>untitled-book.epub</dc:title>"),
        "{text}"
    );
    assert!(!text.contains("<dc:title></dc:title>"), "{text}");
    assert!(!text.contains("<dc:title>sub/"), "{text}");
    // Bad pagination strings are 400 problem+json (declared).
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}?limit=not-a-number", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(
        fx.app,
        &format!("/opds/collections/{}", fx.bob_coll_uuid),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn opds_opensearch_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, headers, body) = get_with_cookie(
        fx.app.clone(),
        "/opds/opensearch.xml",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds/opensearch.xml", status);
    assert_eq!(
        content_type(&headers).as_deref(),
        Some("application/opensearchdescription+xml")
    );
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("<OpenSearchDescription"), "{text}");
    assert!(text.contains("/api/v1/search?q={searchTerms}"), "{text}");
    assert_security_headers(&headers);
    // Unauthenticated is 401 problem+json WITH a Basic challenge.
    let (s, h, b) = get_with_cookie(fx.app, "/opds/opensearch.xml", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    assert!(
        h.get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("Basic")
    );
}

#[tokio::test]
async fn events_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Unauthenticated is 401 problem+json (never an event stream).
    let (s, h, b) = get_with_cookie(fx.app.clone(), "/api/v1/events", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    // Authenticated: text/event-stream. Trigger a real audited edit
    // first, then replay from the pre-edit outbox head.
    let before: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM outbox")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"title": "Alice Zebra Replayed"}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = read_sse(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        Some(before),
        std::time::Duration::from_millis(2000),
    )
    .await;
    assert!(
        text.contains("book.metadata_edited"),
        "own event must stream: {text}"
    );
    assert!(text.contains(&fx.alice_book_uuid), "own uuid: {text}");
    assert!(
        !text.contains(&fx.bob_book_uuid),
        "other users' books never appear in the stream: {text}"
    );
}

async fn read_sse(
    app: Router,
    cookie: Option<&str>,
    last_event_id: Option<i64>,
    wait: std::time::Duration,
) -> String {
    use http_body_util::BodyExt as _;
    let mut b = axum::http::Request::builder().uri("/api/v1/events");
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(id) = last_event_id {
        b = b.header("last-event-id", id.to_string());
    }
    let res = app
        .oneshot(b.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    let mut body = res.into_body();
    let mut bytes = Vec::new();
    let deadline = std::time::Instant::now() + wait;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, body.frame()).await {
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    // Stop once the expected event has arrived.
                    bytes.extend_from_slice(&data);
                    if String::from_utf8_lossy(&bytes).contains("book.metadata_edited") {
                        break;
                    }
                }
            }
            Ok(Some(Err(_))) | Ok(None) => break,
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[tokio::test]
async fn openapi_spec_contract() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    // The served spec is itself a well-formed OpenAPI 3.1 document
    // whose every operation has an operationId and responses.
    assert!(
        spec["info"]["title"]
            .as_str()
            .is_some_and(|t| t.contains("Libri")),
        "info.title: {:?}",
        spec["info"]
    );
    let paths = spec["paths"].as_object().unwrap();
    assert!(!paths.is_empty());
    for (path, item) in paths {
        for (method, op) in item.as_object().unwrap() {
            if !["get", "post", "put", "patch", "delete", "head", "options"]
                .contains(&method.as_str())
            {
                continue;
            }
            assert!(
                op.get("operationId").is_some(),
                "operationId for {method} {path}"
            );
            assert!(
                op["responses"].as_object().is_some_and(|r| !r.is_empty()),
                "responses for {method} {path}"
            );
        }
    }
    // Served spec == ApiDoc render (locks the handler to the
    // documented derive; the raw bytes are served from ApiDoc).
    let rendered: serde_json::Value =
        serde_json::from_str(&ApiDoc::openapi().to_json().unwrap()).unwrap();
    assert_eq!(
        spec, rendered,
        "served /openapi.json must equal ApiDoc::openapi()"
    );
}

#[tokio::test]
async fn spec_media_types_are_accurate() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app).await;
    fn content_keys(
        spec: &serde_json::Value,
        method: &str,
        path: &str,
        status: &str,
    ) -> Vec<String> {
        spec_operation(spec, method, path)["responses"][status]["content"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    }
    // SSE + OPDS say exactly what the handlers serve (no text/plain).
    assert_eq!(
        content_keys(&spec, "get", "/api/v1/events", "200"),
        vec!["text/event-stream"]
    );
    assert_eq!(
        content_keys(&spec, "get", "/opds", "200"),
        vec!["application/atom+xml; charset=utf-8"]
    );
    assert_eq!(
        content_keys(&spec, "get", "/opds/collections/{uuid}", "200"),
        vec!["application/atom+xml; charset=utf-8"]
    );
    assert_eq!(
        content_keys(&spec, "get", "/opds/opensearch.xml", "200"),
        vec!["application/opensearchdescription+xml"]
    );
    // Cover is a single accurate type; downloads declare every
    // sniffed type (spec order is declaration order).
    assert_eq!(
        content_keys(&spec, "get", "/api/v1/books/{uuid}/cover", "200"),
        vec!["image/png"]
    );
    let mut dl_keys = content_keys(
        &spec,
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/download",
        "200",
    );
    dl_keys.sort();
    assert_eq!(
        dl_keys,
        vec![
            "application/epub+zip",
            "application/octet-stream",
            "application/x-mobipocket-ebook"
        ]
    );
    // Errors are problem+json everywhere the spec declares them.
    for (method, path, status) in [
        ("get", "/api/v1/auth/me", "401"),
        ("patch", "/api/v1/books/{uuid}", "422"),
        ("get", "/opds", "401"),
        ("get", "/opds/collections/{uuid}", "404"),
    ] {
        assert_eq!(
            content_keys(&spec, method, path, status),
            vec!["application/problem+json"],
            "{method} {path} {status}"
        );
    }
    // Examples are present where promised.
    let dl = &spec["paths"]["/api/v1/books/{uuid}/files/{file_id}/download"]["get"]["responses"]["200"]
        ["content"]["application/epub+zip"];
    assert!(dl.get("example").is_some(), "download epub example: {dl}");
    let cover = &spec["paths"]["/api/v1/books/{uuid}/cover"]["get"]["responses"]["200"]["content"]
        ["image/png"];
    assert!(cover.get("example").is_some(), "cover example: {cover}");
    let sse =
        &spec["paths"]["/api/v1/events"]["get"]["responses"]["200"]["content"]["text/event-stream"];
    assert!(sse.get("example").is_some(), "sse example: {sse}");
    // The relation fields are in the patch schema (array/map, nullable).
    let patch = &spec["components"]["schemas"]["BookPatch"];
    assert_eq!(
        patch["properties"]["authors"]["type"],
        serde_json::json!(["array", "null"])
    );
    assert_eq!(
        patch["properties"]["tags"]["type"],
        serde_json::json!(["array", "null"])
    );
    assert_eq!(
        patch["properties"]["identifiers"]["type"],
        serde_json::json!(["object", "null"])
    );
    // Detail carries the new fields.
    let detail = &spec["components"]["schemas"]["BookDetailDto"];
    assert!(detail["properties"].get("tags").is_some(), "{detail}");
    assert!(
        detail["properties"].get("identifiers").is_some(),
        "{detail}"
    );
    // Filename fallback is in every book-carrying schema: nullable
    // string with a filename example. The happy-path schema
    // validations in `books_list_contract` / `search_contract` /
    // `shelves_contract` / `book_detail_contract` enforce the served
    // values against these schemas (same routes, map unchanged).
    for schema_name in ["BookDto", "SearchHitDto", "BookDetailDto"] {
        let schema = &spec["components"]["schemas"][schema_name];
        let prop = &schema["properties"]["file_name"];
        assert_eq!(
            prop["type"],
            serde_json::json!(["string", "null"]),
            "{schema_name}.file_name type: {schema}"
        );
        assert_eq!(
            prop["example"], "metadata-less-book.epub",
            "{schema_name}.file_name example: {schema}"
        );
    }
}

// ================= coverage + served-route locking =================

#[tokio::test]
async fn spec_coverage_every_path_has_a_contract_test() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app).await;
    // Operations actually in the served spec.
    let mut actual: Vec<(String, String)> = Vec::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            if [
                "get", "post", "put", "patch", "delete", "head", "options", "trace",
            ]
            .contains(&method.as_str())
            {
                actual.push((method.clone(), path.clone()));
            }
        }
    }
    assert!(!actual.is_empty(), "spec must list its operations");
    let mapped: Vec<(String, String)> = CONTRACT_MAP
        .iter()
        .map(|(m, p, t)| {
            assert!(
                !t.is_empty(),
                "CONTRACT_MAP {m} {p} must name its contract test"
            );
            (m.to_string(), p.to_string())
        })
        .collect();
    // Every spec operation has a contract test.
    let missing: Vec<String> = actual
        .iter()
        .filter(|op| !mapped.contains(op))
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
    assert!(
        missing.is_empty(),
        "spec operations without a contract test (add a CONTRACT_MAP entry + test): {missing:?}"
    );
    // No stale map entries (route removed but map kept).
    let stale: Vec<String> = mapped
        .iter()
        .filter(|op| !actual.contains(op))
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
    assert!(
        stale.is_empty(),
        "CONTRACT_MAP entries gone from the served spec (remove them or restore the route): {stale:?}"
    );
    assert_eq!(
        mapped.len(),
        actual.len(),
        "map and spec must cover exactly the same operations"
    );
}

/// Concretize a spec path for live probing.
fn concrete(spec_path: &str) -> String {
    spec_path
        .replace("{uuid}", NONEXISTENT_UUID)
        .replace("{book_uuid}", NONEXISTENT_UUID)
        .replace("{file_id}", "1")
}

#[tokio::test]
async fn served_routes_match_spec_wrong_method_is_405() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    // Wrong-method probes prove the router *serves* every spec path:
    // a dropped route would answer 404 (fallback), a kept route
    // answers 405 from its method fallback (frontend fallback never
    // serves HTML for wrong-method on known API paths).
    let mut probes: Vec<(String, String)> = Vec::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        let declared: Vec<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .filter(|m| ["get", "post", "put", "patch", "delete", "head", "options"].contains(m))
            .collect();
        let probe = ["post", "delete", "put", "get"]
            .into_iter()
            .find(|m| !declared.contains(m))
            .expect("some undeclared method exists");
        probes.push((probe.to_string(), concrete(path)));
    }
    for (method, uri) in &probes {
        let (status, headers, body) = send(app.clone(), method, uri, None, None, None).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {uri} must be 405 (route served but method not declared)"
        );
        // 405 is not declared in the spec (see module docs); the
        // shape itself is still contractual problem+json.
        let v = assert_problem(&spec, &headers, &body, status);
        assert_eq!(v["title"], "method_not_allowed");
    }
    // Documented non-spec served routes (fixtures for the SPA and the
    // spec endpoint itself; see module docs).
    let (status, headers, _) = get(app.clone(), "/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type(&headers).as_deref(), Some("application/json"));
    let (status, headers, body) = get(app.clone(), "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type(&headers).is_some_and(|ct| ct.starts_with("text/html")),
        "SPA root serves HTML, got {:?}",
        content_type(&headers)
    );
    assert!(!body.is_empty());
}

// ================= security-contract core =================

#[tokio::test]
async fn authz_unauthenticated_identical_across_failure_reasons() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;

    // -- Login surface: unknown / wrong / disabled share ONE 401 body.
    let mut login_bodies: Vec<Vec<u8>> = Vec::new();
    for (username, password) in [("ghost", "correct-horse-123"), ("alice", "wrong-horse-123")] {
        let body = serde_json::json!({"username": username, "password": password}).to_string();
        let (s, h, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/auth/login",
            None,
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{username}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_credentials");
        login_bodies.push(b);
    }
    // Disabled account: same body.
    seed_user(&fx.db, "disabled", "correct-horse-123", "user").await;
    let disabled = fx.db.get_user_by_name("disabled").await.unwrap();
    fx.db.disable_user(disabled.id, true).await.unwrap();
    let body =
        serde_json::json!({"username": "disabled", "password": "correct-horse-123"}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "disabled login");
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_credentials");
    login_bodies.push(b);
    assert_eq!(
        login_bodies[0], login_bodies[1],
        "login failures for unknown vs wrong password must be byte-identical (no enumeration)"
    );
    assert_eq!(
        login_bodies[0], login_bodies[2],
        "login failure for disabled account must be byte-identical too"
    );

    // -- Authenticated-route surface: every credential failure is the
    //    same 401 `unauthenticated` body (expired/revoked/out-of-scope/
    //    garbage/malformed/Basic-on-REST/disabled-owner/no-credential).
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let (_expired_row, expired) =
        seed_token(&fx.db, bob.id, r#"["read"]"#, Some("2000-01-01 00:00:00")).await;
    let (revoked_row, revoked) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
    fx.db.revoke_token(revoked_row.id).await.unwrap();
    let (_write_row, write_only) = seed_token(&fx.db, bob.id, r#"["write"]"#, None).await;
    // Expired session (raw material, like `app::tests`).
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let secret = lgl_auth::mint_session_secret();
    fx.db
        .create_session(
            &lgl_auth::hash_session_secret(&secret),
            &lgl_auth::session_prefix(&secret),
            alice.id,
            "2000-01-01",
            "2099-01-01",
            None,
        )
        .await
        .unwrap();
    let expired_cookie = format!("lgl_session={secret}");
    // Disabled owner's valid-before-disable token.
    let (_row, disabled_token) = seed_token(&fx.db, disabled.id, r#"["read"]"#, None).await;

    let mut denied: Vec<(String, Vec<u8>)> = Vec::new();
    let mut record = |label: &str, h: &HeaderMap, b: &[u8]| {
        let v = assert_problem(&spec, h, b, StatusCode::UNAUTHORIZED);
        assert_eq!(v["title"], "unauthenticated");
        denied.push((label.to_string(), b.to_vec()));
    };
    // No credential, dead cookie, expired session cookie.
    for (label, cookie) in [
        ("no credential", None),
        ("dead cookie", Some("lgl_session=deadbeefdeadbeef")),
        ("expired session", Some(expired_cookie.as_str())),
    ] {
        let (s, h, b) = get_with_cookie(fx.app.clone(), "/api/v1/auth/me", cookie).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{label}");
        record(label, &h, &b);
    }
    // Tokens: garbage, expired, revoked, write-only (out of scope).
    for (label, token) in [
        ("garbage token", format!("lgl_{}", "0".repeat(64))),
        ("expired token", expired),
        ("revoked token", revoked),
        ("write-only token (out of scope)", write_only),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            "GET",
            "/api/v1/auth/me",
            None,
            Some(&token),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{label}");
        record(label, &h, &b);
    }
    // Malformed Authorization (non-Bearer scheme) + empty bearer.
    for (label, raw) in [
        ("Basic on REST route", "Basic YWxpY2U6cHc="),
        ("non-Bearer scheme", "Token xyz"),
        ("empty bearer", "Bearer"),
    ] {
        let (s, h, b) = send_with_raw_auth(
            fx.app.clone(),
            "GET",
            "/api/v1/auth/me",
            Some(&fx.bob_cookie),
            Some(raw),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{label}");
        record(label, &h, &b);
    }
    // Disabled owner's token.
    let (s, h, b) = send(
        fx.app.clone(),
        "GET",
        "/api/v1/auth/me",
        None,
        Some(&disabled_token),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "token of disabled user");
    record("token of disabled user", &h, &b);
    for (label, b) in &denied {
        assert_eq!(
            &denied[0].1, b,
            "every authenticated-route failure must be byte-identical: {label} diverged"
        );
    }
    // Bearer precedence (documented stricter choice): an invalid bearer
    // token never falls back to a valid session cookie.
    let (s, h, b) = send_with_raw_auth(
        fx.app.clone(),
        "GET",
        "/api/v1/auth/me",
        Some(&fx.bob_cookie),
        Some(&format!("Bearer lgl_{}", "0".repeat(64))),
        None,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "bad bearer + good cookie is still 401"
    );
    assert_problem(&spec, &h, &b, s);

    // -- Basic-on-wrong-transport (OPDS): correct password over plain
    //    HTTP without the LAN opt-in is refused, body identical to the
    //    REST unauthenticated body (only the challenge header differs).
    let plain_app = {
        let state =
            AppState::with_db_and_basic(fx._dir.path().to_path_buf(), fx.db.clone(), false, false);
        build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
    };
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode("bob:bob-password-123");
    let (s, h, b) = send_with_raw_auth(
        plain_app,
        "GET",
        "/opds",
        None,
        Some(&format!("Basic {encoded}")),
        None,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "Basic over plain HTTP must be refused by default: {}",
        String::from_utf8_lossy(&b)
    );
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    assert_eq!(
        b, denied[0].1,
        "Basic-on-wrong-transport body must match every other authenticated-route 401"
    );
    assert!(
        h.get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("Basic"),
        "OPDS 401 carries a Basic challenge"
    );
    // Wrong-password Basic is the same body too.
    let encoded = base64::engine::general_purpose::STANDARD.encode("bob:wrong-password");
    let (s, _, b2) = send_with_raw_auth(
        fx.app,
        "GET",
        "/opds",
        None,
        Some(&format!("Basic {encoded}")),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(b2, denied[0].1, "wrong Basic must match the same 401 body");
}

#[tokio::test]
async fn authz_not_found_identical_invisible_vs_nonexistent() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;

    // Reference 404 from book detail (invisible-to-bob book).
    let (s0, h0, ref_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s0, StatusCode::NOT_FOUND);
    let ref_v = assert_problem(&spec, &h0, &ref_404, s0);
    assert_eq!(ref_v["title"], "not_found");

    // Helper: assert a (status, body) pair IS the reference 404.
    let assert_ref_404 = |s: StatusCode, b: &Vec<u8>, label: &str| {
        assert_eq!(s, StatusCode::NOT_FOUND, "{label}");
        assert_eq!(
            *b, ref_404,
            "{label}: invisible must be byte-identical to nonexistent (and to detail 404)"
        );
    };

    // 1) Detail: invisible vs nonexistent.
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_ref_404(s, &b, "detail nonexistent");

    // 2) Download: invisible book+file, cross-book swap, nonexistent
    //    ids — all the reference 404, with no Content-Disposition.
    for uri in [
        format!("/api/v1/books/{}/files/999999/download", fx.alice_book_uuid),
        format!(
            "/api/v1/books/{}/files/{}/download",
            fx.bob_book_uuid, 999999
        ),
        format!("/api/v1/books/{NONEXISTENT_UUID}/files/999999/download"),
        format!("/api/v1/books/{}/files/abc/download", fx.bob_book_uuid),
    ] {
        let (s, h, b) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
        assert_ref_404(s, &b, &uri);
        assert!(h.get("content-disposition").is_none(), "{uri}");
        assert!(
            h.get(header::CONTENT_LENGTH).is_none() || b == ref_404,
            "{uri}"
        );
    }

    // 3) Cover: invisible vs nonexistent.
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_ref_404(s, &b, "cover invisible");
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{NONEXISTENT_UUID}/cover"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_ref_404(s, &b, "cover nonexistent");

    // 4) OPDS acquisition: invisible vs nonexistent collection.
    let (s, _, _b) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    // bob sees his own collection (sanity: 200), so the invisible case is
    // alice's collection as bob (below).
    assert_eq!(s, StatusCode::OK, "own collection must serve");
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_ref_404(s, &b, "acquisition nonexistent");
    // Alice's collection as bob (invisible): fetch alice's uuid via her API.
    let alice_coll_uuid = {
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            "/api/v1/collections",
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
        cols.as_array().unwrap()[0]["uuid"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{alice_coll_uuid}"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_ref_404(s, &b, "acquisition invisible");

    // 5) Shelf: bob → alice's shelf vs nonexistent uuid (all methods).
    let body = serde_json::json!({"name": "Alice Shelf"}).to_string();
    let (s, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/shelves",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let shelf_uuid: String = serde_json::from_slice::<serde_json::Value>(&resp).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string();
    for method in ["GET", "DELETE"] {
        let (s, _, b) = send(
            fx.app.clone(),
            method,
            &format!("/api/v1/shelves/{shelf_uuid}"),
            Some(&fx.bob_cookie),
            None,
            None,
        )
        .await;
        assert_ref_404(s, &b, &format!("shelf {method} foreign"));
        let (s, _, b) = send(
            fx.app.clone(),
            method,
            &format!("/api/v1/shelves/{NONEXISTENT_UUID}"),
            Some(&fx.bob_cookie),
            None,
            None,
        )
        .await;
        assert_ref_404(s, &b, &format!("shelf {method} nonexistent"));
    }
    // 6) Shelf add-book: foreign shelf, invisible book, nonexistent book.
    let body = serde_json::json!({"book_uuid": fx.alice_book_uuid}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/shelves/{shelf_uuid}/books"),
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_ref_404(s, &b, "shelf add-book foreign shelf");
    // Bob's own shelf + invisible book vs nonexistent book.
    let body = serde_json::json!({"name": "Bob Shelf"}).to_string();
    let (s, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/shelves",
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let bob_shelf: String = serde_json::from_slice::<serde_json::Value>(&resp).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string();
    for (label, candidate) in [
        ("invisible book", fx.alice_book_uuid.as_str()),
        ("nonexistent book", NONEXISTENT_UUID),
    ] {
        let body = serde_json::json!({"book_uuid": candidate}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/shelves/{bob_shelf}/books"),
            Some(&fx.bob_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_ref_404(s, &b, &format!("shelf add-book {label}"));
    }
    // 7) PATCH: invisible vs nonexistent.
    let body = serde_json::json!({"title": "Stolen"}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_ref_404(s, &b, "patch invisible");
    let (s, _, b) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_ref_404(s, &b, "patch nonexistent");

    // 8) Bulk edit: the symmetric oracle — 422 not_editable, generic,
    //    no uuid named, identical for invisible vs nonexistent batches.
    let batch = |other: &str| {
        serde_json::json!({
            "uuids": [fx.bob_book_uuid, other],
            "patch": {"language": "de"}
        })
        .to_string()
    };
    let (s1, h1, b1) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.bob_cookie),
        None,
        Some(&batch(&fx.alice_book_uuid)),
    )
    .await;
    let (s2, _, b2) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.bob_cookie),
        None,
        Some(&batch(NONEXISTENT_UUID)),
    )
    .await;
    assert_eq!(s1, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(s2, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(b1, b2, "bulk invisible vs nonexistent must be identical");
    let v = assert_problem(&spec, &h1, &b1, s1);
    assert_eq!(v["title"], "not_editable");
    let text = String::from_utf8_lossy(&b1);
    for uuid in [
        fx.alice_book_uuid.as_str(),
        NONEXISTENT_UUID,
        fx.bob_book_uuid.as_str(),
    ] {
        assert!(!text.contains(uuid), "422 must never name a uuid: {text}");
    }

    // 9) Shelf remove-book: foreign/nonexistent shelf is 404; removing a
    //    nonexistent book from an owned shelf is 204 (oracle-free, by
    //    design — removal cannot probe invisible books).
    let (s, _, b) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/shelves/{shelf_uuid}/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_ref_404(s, &b, "shelf remove-book foreign shelf");
    let (s, _, _) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/shelves/{bob_shelf}/books/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "remove is oracle-free 204");
    // Remove on a nonexistent shelf is still 404.
    let (s, _, b) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/shelves/{NONEXISTENT_UUID}/books/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_ref_404(s, &b, "shelf remove-book nonexistent shelf");
}

#[tokio::test]
async fn counts_and_facets_are_post_filter() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;

    // /books totals are per-user; neither equals the global count (2).
    for (cookie, title) in [
        (&fx.alice_cookie, "Alice Zebra"),
        (&fx.bob_cookie, "Bob Zebra"),
    ] {
        let (s, _, body) = get_with_cookie(fx.app.clone(), "/api/v1/books", Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert_valid_response_body(&spec, "get", "/api/v1/books", s, &body);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 1, "post-filter total: {v}");
        assert_eq!(v["items"][0]["title"], title);
    }
    // Collection book_count is post-filter (alice 1, never 2).
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/collections",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/collections", s, &body);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(cols.as_array().unwrap()[0]["book_count"], 1);
    // Search totals + facet counts are post-filter and shift only for
    // the authorized user when a visible book is added.
    for (cookie, title) in [
        (&fx.alice_cookie, "Alice Zebra"),
        (&fx.bob_cookie, "Bob Zebra"),
    ] {
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/search?q=Zebra", Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert_valid_response_body(&spec, "get", "/api/v1/search", s, &body);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 1, "post-filter search total: {v}");
        assert_eq!(v["items"][0]["title"], title);
        assert_eq!(
            v["facets"]["authors"][0]["count"], 1,
            "facet counts are post-filter: {v}"
        );
        assert_eq!(v["facets"]["formats"][0]["count"], 1);
    }
    let alice_coll_id: i64 =
        sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    let zed = fx.db.ensure_author("Zed Author").await.unwrap();
    let extra = fx
        .db
        .insert_book("Zebra Nights", "zebra nights", None, None, None, None, None)
        .await
        .unwrap();
    fx.db.link_author(extra.id, zed, 0).await.unwrap();
    let raw = format!("{}.epub", extra.uuid);
    fx.db
        .insert_file(
            extra.id,
            alice_coll_id,
            &raw,
            &raw,
            "epub",
            10,
            1,
            "fp-zn",
            None,
        )
        .await
        .unwrap();
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Zebra",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 2);
    assert_eq!(v["facets"]["authors"][0]["count"], 2);
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Zebra",
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        v["total"], 1,
        "bob is unaffected by alice's visible book: {v}"
    );
    // Shelf book_count re-checks visibility: hide the book and the
    // count drops to zero (the membership row still exists).
    let body = serde_json::json!({"name": "Watch"}).to_string();
    let (s, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/shelves",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let shelf_uuid: String = serde_json::from_slice::<serde_json::Value>(&resp).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string();
    let body = serde_json::json!({"book_uuid": fx.alice_book_uuid}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/shelves/{shelf_uuid}/books"),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/shelves/{uuid}", s, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["book_count"], 1);
    fx.db.set_book_hidden(fx.alice_book_id, true).await.unwrap();
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        v["book_count"], 0,
        "hidden books recompute out of the shelf count: {v}"
    );
    assert!(v["books"].as_array().unwrap().is_empty());
}

// ================= negative shapes =================

#[tokio::test]
async fn negative_shapes_return_problem_json() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;

    // Wrong types / missing required fields / unknown fields are all
    // 400 problem+json, never 500, never HTML.
    let alice_book_uri = format!("/api/v1/books/{}", fx.alice_book_uuid);
    let cases: Vec<(&str, &str, Option<&str>, &str, &str)> = vec![
        (
            "login wrong type",
            "POST",
            None,
            "/api/v1/auth/login",
            r#"{"username": 123, "password": "x"}"#,
        ),
        (
            "login missing field",
            "POST",
            None,
            "/api/v1/auth/login",
            r#"{"username": "alice"}"#,
        ),
        (
            "login malformed",
            "POST",
            None,
            "/api/v1/auth/login",
            "not-json",
        ),
        (
            "shelf wrong type",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/shelves",
            r#"{"name": 42}"#,
        ),
        (
            "shelf missing name",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/shelves",
            r#"{"shared": false}"#,
        ),
        (
            "shelf unknown field",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/shelves",
            r#"{"name": "x", "extra": 1}"#,
        ),
        (
            "patch wrong type",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{"title": 42}"#,
        ),
        (
            "patch empty",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{}"#,
        ),
        (
            "patch unknown field",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{"bogus_field": "X"}"#,
        ),
        (
            "patch wrong-typed relation",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{"authors": "X"}"#,
        ),
        (
            "patch empty relation entry",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{"tags": [""]}"#,
        ),
        (
            "bulk wrong type",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/books/bulk-edit",
            r#"{"uuids": "x", "patch": {"language": "de"}}"#,
        ),
        (
            "bulk missing uuids",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/books/bulk-edit",
            r#"{"patch": {"language": "de"}}"#,
        ),
        (
            "shelf-add wrong type",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/shelves/whatever/books",
            r#"{"book_uuid": 123}"#,
        ),
    ];
    for (label, method, cookie, uri, body) in cases {
        let (s, h, b) = send(fx.app.clone(), method, uri, cookie, None, Some(body)).await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "{label}: must be 400, got {s}: {}",
            String::from_utf8_lossy(&b)
        );
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input", "{label}");
        assert_ne!(
            content_type(&h).as_deref(),
            Some("text/html; charset=utf-8"),
            "{label}: never HTML"
        );
    }
    // Oversized field (> formats ParseLimits max_field_len 65536) is
    // 400, not truncation nor 500.
    let huge = "x".repeat(65_537);
    let body = serde_json::json!({"title": huge}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    // Oversized body (> Axum's 2MB JSON limit) collapses to the same
    // 400 problem+json (not 413/500/HTML; see module docs).
    let big = format!(
        "{{\"username\": \"{}\", \"password\": \"x\"}}",
        "a".repeat(3 * 1024 * 1024)
    );
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some(&big),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "oversized body must be 400, got {s}"
    );
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    // Bad pagination strings are 400 problem+json, never 500.
    let (s, h, b) = get_with_cookie(
        fx.app,
        "/api/v1/books?limit=not-a-number",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn unknown_api_routes_return_problem_json() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    for (method, uri) in [
        ("GET", "/api/nope"),
        ("POST", "/api/v1/nope"),
        ("DELETE", "/api/v1/does-not-exist"),
        ("GET", "/api/v1/books-extra"),
        ("POST", "/opds/nope"),
    ] {
        let (s, h, b) = send(app.clone(), method, uri, None, None, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(
            content_type(&h).as_deref(),
            Some("application/problem+json"),
            "{method} {uri} must keep JSON Content-Type (never HTML)"
        );
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "not_found");
        assert!(!String::from_utf8_lossy(&b).contains("<html"));
    }
}

// ================= mutation canary =================
//
// This test intentionally proves the schema assertions bite: it plants
// a consumer-visible breakage (rename of a required DTO field as the
// API would send it) and asserts validation RED under the canary and
// GREEN without it. The canary mutates only the in-memory JSON the
// validator sees (the server behaviour itself is unchanged and
// covered by the other contract tests); the STATUS.md transcript
// shows the real red→revert cycle against the live server code.

#[tokio::test]
async fn mutation_breakage_turns_suite_red() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/me", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let mut v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // Healthy: validates.
    assert_valid_named_schema(&spec, "CurrentUser", &v);
    // Canary breakage: the server stops sending a required field.
    let obj = v.as_object_mut().unwrap();
    obj.remove("username");
    let validator = validator_for_fragment(
        &spec,
        &spec["components"]["schemas"]["CurrentUser"],
        "mutation canary",
    );
    let errors: Vec<String> = validator.iter_errors(&v).map(|e| e.to_string()).collect();
    assert!(
        !errors.is_empty(),
        "canary: removing required CurrentUser.username must FAIL validation"
    );
    println!("mutation canary correctly fails: {errors:?}");
}
