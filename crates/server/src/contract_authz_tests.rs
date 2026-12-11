//! Unauthenticated-identity contract test.

use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, StatusCode, header};
use std::net::SocketAddr;

use crate::app::build_router;
use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;
use crate::state::AppState;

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
