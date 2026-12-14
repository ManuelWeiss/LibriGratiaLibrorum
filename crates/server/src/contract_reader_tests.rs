//! Reader-config contract tests (Phase 4 reader slice 1).

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn reader_config_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, headers, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/reader-config",
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/api/v1/reader-config", status);
    assert_valid_response_body(&spec, "get", "/api/v1/reader-config", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // Default fixture state has no `reader_base_url` configured.
    assert_eq!(v["reader_base_url"], serde_json::Value::Null);
    assert_eq!(v["mode"], "dev-fallback");
    assert_security_headers(&headers);
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/reader-config", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
