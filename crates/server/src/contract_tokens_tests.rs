//! OPDS-token contract tests (Phase 4 §12 item 2).

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn tokens_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;

    // Empty list: 200 array-valid.
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/tokens", Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/auth/tokens", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(v.as_array().unwrap().is_empty(), "no tokens yet: {v}");

    // Issue: declared 201, body validates (secret + read scope).
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/tokens",
        Some(&fx.bob_cookie),
        None,
        Some(r#"{"name":"kobo","expires_days":30}"#),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "issue: {}",
        String::from_utf8_lossy(&body)
    );
    assert_valid_response_body(&spec, "post", "/api/v1/auth/tokens", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let token = v["token"].as_str().unwrap().to_string();
    let id = v["id"].as_i64().unwrap();
    assert!(token.starts_with("lgl_"), "token shape: {token}");
    assert_eq!(v["scopes"], serde_json::json!(["read"]));

    // The issued token works on the OPDS surface (declared 200s).
    let (status, _, body) = send(fx.app.clone(), "GET", "/opds", None, Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds", status);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("bob-priv"), "bob nav: {text}");
    assert!(
        !text.contains(&token),
        "feed must not echo the token: {text}"
    );

    // List now shows it without the secret, then revoke (204
    // declared), then the token is the shared 401 and the id 404s.
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/tokens", Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/auth/tokens", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["id"], id);
    assert!(v[0].get("token").is_none(), "list carries no secret: {v}");
    let (status, _, body) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/auth/tokens/{id}"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "delete", "/api/v1/auth/tokens/{id}", status);
    assert!(body.is_empty(), "204 must be empty");
    let (status, headers, body) =
        send(fx.app.clone(), "GET", "/opds", None, Some(&token), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &headers, &body, status);
    let (status, headers, body) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/auth/tokens/{id}"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "double revoke is the plain 404"
    );
    let v = assert_problem(&spec, &headers, &body, status);
    assert_eq!(v["title"], "not_found");

    // Regenerate: 201 carries a fresh secret; the old token dies.
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/tokens",
        Some(&fx.bob_cookie),
        None,
        Some(r#"{"name":"kobo2"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let rot_id = v["id"].as_i64().unwrap();
    let rot_old = v["token"].as_str().unwrap().to_string();
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/auth/tokens/{rot_id}/regenerate"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "regenerate: {}",
        String::from_utf8_lossy(&body)
    );
    assert_valid_response_body(
        &spec,
        "post",
        "/api/v1/auth/tokens/{id}/regenerate",
        status,
        &body,
    );
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_ne!(v["token"].as_str().unwrap(), rot_old);
    assert_eq!(v["name"], "kobo2");
    let (status, _, _) = send(fx.app.clone(), "GET", "/opds", None, Some(&rot_old), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "old token must be dead");

    // Session-only gate: a valid bearer (the rotated token) cannot
    // manage tokens — identical 401 on every management verb.
    let live = v["token"].as_str().unwrap().to_string();
    let (status, headers, body) = send(
        fx.app.clone(),
        "GET",
        "/api/v1/auth/tokens",
        None,
        Some(&live),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "bearer list");
    assert_problem(&spec, &headers, &body, status);
    let (status, headers, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/tokens",
        None,
        Some(&live),
        Some(r#"{"name":"x"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "bearer issue");
    assert_problem(&spec, &headers, &body, status);

    // Validation: bad name + scope-asking body are declared 400s.
    for req in [r#"{"name":""}"#, r#"{"name":"ok","scopes":["write"]}"#] {
        let (status, headers, body) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/auth/tokens",
            Some(&fx.bob_cookie),
            None,
            Some(req),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{req}");
        let v = assert_problem(&spec, &headers, &body, status);
        assert_eq!(v["title"], "invalid_input");
    }
    // Unauthenticated management is the shared 401.
    let (status, headers, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/tokens",
        None,
        None,
        Some(r#"{"name":"x"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &headers, &body, status);
}
