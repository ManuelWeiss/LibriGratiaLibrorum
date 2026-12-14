//! Reader-config tests (Phase 4 reader slice 1).

use axum::http::StatusCode;

use crate::reader::normalised_reader_base_url;
use crate::test_support::*;

#[test]
fn reader_base_url_normalisation() {
    assert_eq!(normalised_reader_base_url(None), None);
    assert_eq!(normalised_reader_base_url(Some("")), None);
    assert_eq!(normalised_reader_base_url(Some("   ")), None);
    assert_eq!(
        normalised_reader_base_url(Some("https://reader.example.com")),
        Some("https://reader.example.com".to_string())
    );
    assert_eq!(
        normalised_reader_base_url(Some("https://reader.example.com/")),
        Some("https://reader.example.com".to_string())
    );
    assert_eq!(
        normalised_reader_base_url(Some("  https://reader.example.com///  ")),
        Some("https://reader.example.com".to_string())
    );
    // Non-http(s) schemes fail closed to dev fallback.
    assert_eq!(
        normalised_reader_base_url(Some("javascript:alert(1)")),
        None
    );
    assert_eq!(normalised_reader_base_url(Some("data:text/html,hi")), None);
    assert_eq!(
        normalised_reader_base_url(Some("ftp://reader.example.com")),
        None
    );
}

#[tokio::test]
async fn reader_config_dev_fallback_when_unset() {
    let (_dir, db, app) = db_app(true).await;
    let _user = seed_user(&db, "alice", "alicepw12345", "user").await;
    let (headers, _body) = login_ok(app.clone(), "alice", "alicepw12345").await;
    let cookie = cookie_from(&headers);
    let (s, h, b) = get_with_cookie(app.clone(), "/api/v1/reader-config", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_security_headers(&h);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["reader_base_url"], serde_json::Value::Null);
    assert_eq!(v["mode"], "dev-fallback");
    // Unauthenticated is 401 (same shape as every protected route).
    let (s, h, b) = get_with_cookie(app, "/api/v1/reader-config", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "unauthenticated");
}

#[tokio::test]
async fn reader_config_isolated_when_configured() {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let _user = seed_user(&db, "alice", "alicepw12345", "user").await;
    let state = crate::state::AppState::with_db(dir.path().to_path_buf(), db, true)
        .with_reader_base_url(Some("https://reader.example.com/".to_string()));
    let app = crate::app::build_router(state);
    let app = app.layer(axum::extract::connect_info::MockConnectInfo(
        std::net::SocketAddr::from(([127, 0, 0, 1], 40000)),
    ));
    let (headers, _body) = login_ok(app.clone(), "alice", "alicepw12345").await;
    let cookie = cookie_from(&headers);
    let (s, _, b) = get_with_cookie(app, "/api/v1/reader-config", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["reader_base_url"], "https://reader.example.com");
    assert_eq!(v["mode"], "isolated");
}
