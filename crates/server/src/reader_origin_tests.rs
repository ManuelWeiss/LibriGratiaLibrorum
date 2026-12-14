//! Isolated reader origin tests (Phase 4 reader slice 2).

use axum::http::{HeaderMap, StatusCode};

use crate::reader_origin::{
    app_frame_ancestors, is_reader_host, is_reader_path, normalised_authority, reader_csp,
};
use crate::state::AppState;
use crate::test_support::*;

fn headers_with_host(host: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        axum::http::HeaderName::from_static("host"),
        axum::http::HeaderValue::from_str(host).unwrap(),
    );
    h
}

#[test]
fn authority_and_host_matching_units() {
    assert_eq!(
        normalised_authority("https://reader.example.com/"),
        Some(("https".to_string(), "reader.example.com".to_string()))
    );
    assert_eq!(
        normalised_authority("https://Reader.Example.COM:443/"),
        Some(("https".to_string(), "reader.example.com".to_string()))
    );
    assert_eq!(
        normalised_authority("http://localhost:18123"),
        Some(("http".to_string(), "localhost:18123".to_string()))
    );
    assert_eq!(normalised_authority("javascript:alert(1)"), None);
    assert_eq!(normalised_authority("ftp://reader.example.com"), None);
    assert_eq!(normalised_authority(""), None);

    assert!(is_reader_host(
        &headers_with_host("reader.example.com"),
        Some("https://reader.example.com")
    ));
    assert!(is_reader_host(
        &headers_with_host("READER.example.com"),
        Some("https://reader.example.com/")
    ));
    assert!(!is_reader_host(
        &headers_with_host("127.0.0.1:18123"),
        Some("https://reader.example.com")
    ));
    assert!(is_reader_host(
        &headers_with_host("localhost:18123"),
        Some("http://localhost:18123")
    ));
    assert!(!is_reader_host(
        &headers_with_host("localhost:18124"),
        Some("http://localhost:18123")
    ));
    assert!(!is_reader_host(
        &HeaderMap::new(),
        Some("https://reader.example.com")
    ));
    assert!(!is_reader_host(
        &headers_with_host("reader.example.com"),
        None
    ));

    assert!(is_reader_path("/reader"));
    assert!(is_reader_path("/reader/"));
    assert!(is_reader_path("/reader.html"));
    assert!(is_reader_path("/assets/reader-abc.js"));
    assert!(!is_reader_path("/"));
    assert!(!is_reader_path("/api/v1/reader-config"));
    assert!(!is_reader_path("/reader-frame.html"));

    assert_eq!(
        app_frame_ancestors(Some("https://app.example.com/")),
        "https://app.example.com"
    );
    assert_eq!(app_frame_ancestors(None), "'self'");
    assert_eq!(app_frame_ancestors(Some("javascript:alert(1)")), "'self'");

    let csp = reader_csp(Some("https://app.example.com"));
    assert!(csp.contains("img-src 'self'"), "{csp}");
    assert!(csp.contains("media-src 'self'"), "{csp}");
    assert!(csp.contains("font-src 'self'"), "{csp}");
    assert!(csp.contains("script-src 'self'"), "{csp}");
    assert!(
        csp.contains("frame-ancestors https://app.example.com"),
        "{csp}"
    );
    assert!(!csp.contains('*'), "{csp}");
    assert!(
        !csp.contains("https:") || csp.contains("frame-ancestors https:"),
        "{csp}"
    );
    assert!(!csp.contains("unsafe-inline; sdk"), "{csp}");
    assert!(reader_csp(None).contains("frame-ancestors 'self'"));
}

async fn reader_app(reader_base: &str, base: Option<&str>) -> (tempfile::TempDir, axum::Router) {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let state = AppState::with_db(dir.path().to_path_buf(), db, true)
        .with_reader_base_url(Some(reader_base.to_string()))
        .with_base_url(base.map(str::to_string));
    let app = crate::app::build_router(state);
    let app = app.layer(axum::extract::connect_info::MockConnectInfo(
        std::net::SocketAddr::from(([127, 0, 0, 1], 40000)),
    ));
    (dir, app)
}

#[tokio::test]
async fn reader_origin_serves_document_with_reader_csp_and_no_cookie() {
    let (_dir, app) = reader_app(
        "https://reader.example.com",
        Some("https://app.example.com"),
    )
    .await;
    let (s, h, body) = get_with_headers(
        app.clone(),
        "/reader?book=00000000-0000-7000-8000-000000000000&file=1",
        None,
        &[("host", "reader.example.com")],
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let csp = h
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("img-src 'self'"), "{csp}");
    assert!(csp.contains("media-src 'self'"), "{csp}");
    assert!(csp.contains("font-src 'self'"), "{csp}");
    assert!(csp.contains("script-src 'self'"), "{csp}");
    assert!(
        csp.contains("frame-ancestors https://app.example.com"),
        "{csp}"
    );
    assert_eq!(
        h.get("x-frame-options").and_then(|v| v.to_str().ok()),
        Some("ALLOW-FROM https://app.example.com")
    );
    assert_eq!(
        h.get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    // No app cookie is ever set for the reader host.
    assert!(h.get("set-cookie").is_none(), "reader must not set cookies");
    // ES modules from the opaque sandbox need CORS (see module docs).
    assert_eq!(
        h.get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("*")
    );
    assert!(!body.is_empty());

    // Same-config fallback: no base_url => frame-ancestors 'self'.
    let (_dir2, app2) = reader_app("https://reader.example.com", None).await;
    let (s, h, _) =
        get_with_headers(app2, "/reader", None, &[("host", "reader.example.com")]).await;
    assert_eq!(s, StatusCode::OK);
    let csp = h
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("frame-ancestors 'self'"), "{csp}");
    assert_eq!(
        h.get("x-frame-options").and_then(|v| v.to_str().ok()),
        Some("SAMEORIGIN")
    );
    assert!(h.get("set-cookie").is_none());
}

#[tokio::test]
async fn reader_origin_blocks_privileged_api_and_app_stays_app() {
    let (_dir, app) = reader_app(
        "https://reader.example.com",
        Some("https://app.example.com"),
    )
    .await;
    // Every non-reader path on the reader host is the identical 404
    // (even a valid login body cannot mint a reader-host cookie).
    for uri in [
        "/",
        "/healthz",
        "/openapi.json",
        "/api/v1/reader-config",
        "/api/v1/auth/me",
        "/robots.txt",
        "/assets/missing.js",
    ] {
        let (s, h, b) =
            get_with_headers(app.clone(), uri, None, &[("host", "reader.example.com")]).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json"),
            "{uri}"
        );
        assert!(h.get("set-cookie").is_none(), "{uri}");
        assert!(
            h.get("access-control-allow-origin").is_none(),
            "{uri}: no CORS on API 404s"
        );
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "not_found", "{uri}");
    }
    // Login on the reader host cannot set a cookie either.
    let (s, h, _) = on_req_with_headers(
        app.clone(),
        "POST",
        "/api/v1/auth/login",
        false,
        None,
        None,
        Some(r#"{"username":"alice","password":"alicepw12345"}"#),
        &[("host", "reader.example.com")],
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(h.get("set-cookie").is_none());

    // The app host is unaffected: /reader serves the SPA index
    // (app CSP, never the reader bundle) and / serves the app.
    let (s, h, body) = get_with_cookie(app.clone(), "/reader", None).await;
    assert_eq!(s, StatusCode::OK);
    let csp = h
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
    assert!(h.get("set-cookie").is_none());
    assert!(String::from_utf8_lossy(&body).contains("id=\"app\""));
    // Dev fallback (no reader_base_url): every host is the app.
    let (_dir0, app0) = temp_app();
    let (s, _, _) =
        get_with_headers(app0, "/reader", None, &[("host", "reader.example.com")]).await;
    assert_eq!(s, StatusCode::OK);
}
