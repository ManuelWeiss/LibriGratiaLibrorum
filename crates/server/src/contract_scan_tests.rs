//! Scan-trigger contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn scan_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Alice has write on alice-priv: happy path 200 ScanResponse.
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(
        &spec,
        "post",
        "/api/v1/collections/{name}/scan",
        status,
        &body,
    );
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    for field in [
        "added",
        "updated",
        "moved",
        "restored",
        "missing",
        "generation",
        "outcome",
    ] {
        assert!(v.get(field).is_some(), "scan response carries {field}: {v}");
    }
    assert!(v["generation"].as_i64().unwrap() >= 1);
    assert!(v["outcome"].as_str().is_some());
    // Bob has only read on bob-priv... alice cannot see it at all:
    // invisible is the identical 404 as a nonexistent collection.
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/bob-priv/scan",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let invisible = assert_problem(&spec, &h, &b, s);
    assert_eq!(invisible["title"], "not_found");
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/no-such-collection/scan",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let nonexistent = assert_problem(&spec, &h, &b, s);
    assert_eq!(nonexistent, invisible);
    // Bob sees bob-priv but only with read: 422 generic, no oracle.
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/bob-priv/scan",
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Unauthenticated is 401.
    let (s, h, b) = send(
        fx.app,
        "POST",
        "/api/v1/collections/alice-priv/scan",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
}
