//! SSE connection-cap tests: global + per-user enforcement, the 429
//! problem shape, and no-leak guarantees on every stream exit path.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::to_bytes;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, StatusCode, header};

use crate::app::build_router;
use crate::state::AppState;
use crate::test_build::events_response;
use crate::test_library::{alice_bob_cookies, seed_library_users};
use crate::test_support::{cookie_from, login_ok};

struct Capped {
    _dir: tempfile::TempDir,
    db: lgl_storage::Db,
    state: AppState,
    app: Router,
    alice_cookie: String,
    bob_cookie: String,
    admin_cookie: String,
    alice_id: i64,
    bob_id: i64,
    admin_id: i64,
}

async fn capped(max_global: u32, max_per_user: u32) -> Capped {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let (alice, bob, admin) = seed_library_users(&db).await;
    let state = AppState::with_db_roots(dir.path().to_path_buf(), db.clone(), true, vec![])
        .with_sse_caps(max_global, max_per_user);
    let app = build_router(state.clone());
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    let (ah, _) = login_ok(app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&ah);
    Capped {
        _dir: dir,
        db,
        state,
        app,
        alice_cookie,
        bob_cookie,
        admin_cookie,
        alice_id: alice.id,
        bob_id: bob.id,
        admin_id: admin.id,
    }
}

/// Open one stream without draining it: holding the returned body
/// keeps the stream (and its counters) live, dropping it simulates a
/// client disconnect.
async fn open(app: &Router, cookie: &str) -> (StatusCode, HeaderMap, axum::body::Body) {
    events_response(app.clone(), Some(cookie), None).await
}

async fn assert_capped(body: axum::body::Body) {
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["title"], "rate_limited");
    assert_eq!(v["status"], 429);
}

/// Poll until the server-wide live-stream count reaches `expected`
/// (stream tasks exit asynchronously after their body drops — within
/// one 250 ms poll — so only a bounded wait is well-defined).
async fn wait_global(state: &AppState, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (global, _) = state.sse_counts(0);
        if global == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "SSE global count stuck at {global}, expected {expected}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn per_user_cap_is_enforced_with_retry_after() {
    let fx = capped(64, 2).await;
    let (s1, _, body1) = open(&fx.app, &fx.alice_cookie).await;
    let (s2, _, body2) = open(&fx.app, &fx.alice_cookie).await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(fx.state.sse_counts(fx.alice_id), (2, 2));

    // The third stream for the same user is refused with the 429
    // problem shape and must not consume a slot.
    let (s3, h3, body3) = open(&fx.app, &fx.alice_cookie).await;
    assert_eq!(s3, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        h3.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("5")
    );
    assert_eq!(
        h3.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    assert_capped(body3).await;
    assert_eq!(fx.state.sse_counts(fx.alice_id), (2, 2));

    // Another user is unaffected by alice's full per-user budget.
    let (sb, _, bob_body) = open(&fx.app, &fx.bob_cookie).await;
    assert_eq!(sb, StatusCode::OK);
    assert_eq!(fx.state.sse_counts(fx.bob_id), (3, 1));

    drop(body1);
    drop(body2);
    drop(bob_body);
    wait_global(&fx.state, 0).await;
    assert_eq!(fx.state.sse_counts(fx.alice_id), (0, 0));
    assert_eq!(fx.state.sse_counts(fx.bob_id), (0, 0));
}

#[tokio::test]
async fn global_cap_is_enforced_across_users() {
    let fx = capped(2, 8).await;
    let (s1, _, alice_body) = open(&fx.app, &fx.alice_cookie).await;
    let (s2, _, bob_body) = open(&fx.app, &fx.bob_cookie).await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(fx.state.sse_counts(fx.alice_id).0, 2);

    // The global cap is full: alice's next stream is refused even
    // though her per-user budget is nowhere near its cap.
    let (s, h, body) = open(&fx.app, &fx.alice_cookie).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        h.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("5")
    );
    assert_capped(body).await;

    // Freeing one slot admits the next stream again.
    drop(bob_body);
    wait_global(&fx.state, 1).await;
    let (s, _, body) = open(&fx.app, &fx.bob_cookie).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(fx.state.sse_counts(fx.bob_id), (2, 1));

    drop(alice_body);
    drop(body);
    wait_global(&fx.state, 0).await;
    assert_eq!(fx.state.sse_counts(fx.alice_id), (0, 0));
    assert_eq!(fx.state.sse_counts(fx.bob_id), (0, 0));
}

#[tokio::test]
async fn per_user_budgets_are_separate_for_users_and_admins() {
    let fx = capped(64, 1).await;
    // Each account has a budget of one live stream regardless of role;
    // the admin counts against its own `user_id`, never against the
    // other users' budgets.
    let (s, _, alice_body) = open(&fx.app, &fx.alice_cookie).await;
    let (s2, _, bob_body) = open(&fx.app, &fx.bob_cookie).await;
    let (s3, _, admin_body) = open(&fx.app, &fx.admin_cookie).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(s3, StatusCode::OK);
    assert_eq!(fx.state.sse_counts(fx.alice_id), (3, 1));
    assert_eq!(fx.state.sse_counts(fx.bob_id).1, 1);
    assert_eq!(fx.state.sse_counts(fx.admin_id).1, 1);

    let attempts: [(&str, i64); 3] = [
        (fx.alice_cookie.as_str(), fx.alice_id),
        (fx.bob_cookie.as_str(), fx.bob_id),
        (fx.admin_cookie.as_str(), fx.admin_id),
    ];
    for (cookie, user_id) in attempts {
        let (s, _, body) = open(&fx.app, cookie).await;
        assert_eq!(
            s,
            StatusCode::TOO_MANY_REQUESTS,
            "user {user_id} second stream"
        );
        assert_capped(body).await;
    }

    drop(alice_body);
    drop(bob_body);
    drop(admin_body);
    wait_global(&fx.state, 0).await;
    assert_eq!(fx.state.sse_counts(fx.alice_id), (0, 0));
    assert_eq!(fx.state.sse_counts(fx.bob_id), (0, 0));
    assert_eq!(fx.state.sse_counts(fx.admin_id), (0, 0));
}

#[tokio::test]
async fn counts_return_to_baseline_after_disconnects() {
    let fx = capped(8, 8).await;
    assert_eq!(fx.state.sse_counts(fx.alice_id), (0, 0));

    let mut bodies = Vec::new();
    for _ in 0..8 {
        let (s, _, body) = open(&fx.app, &fx.alice_cookie).await;
        assert_eq!(s, StatusCode::OK);
        bodies.push(body);
    }
    assert_eq!(fx.state.sse_counts(fx.alice_id), (8, 8));

    // The 9th stream exceeds the (dual) 8-stream cap: refused, and
    // the refusal itself must not consume a slot.
    let (s, _, refused) = open(&fx.app, &fx.alice_cookie).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert_capped(refused).await;
    assert_eq!(fx.state.sse_counts(fx.alice_id), (8, 8));

    // Every stream closes (client disconnect): no slot may leak.
    drop(bodies);
    wait_global(&fx.state, 0).await;
    assert_eq!(fx.state.sse_counts(fx.alice_id), (0, 0));
}

#[tokio::test]
async fn disabled_user_streams_release_their_slots() {
    let fx = capped(4, 4).await;
    let (s, _, body) = open(&fx.app, &fx.alice_cookie).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(fx.state.sse_counts(fx.alice_id), (1, 1));

    // The producer task re-checks account state on every 250 ms poll;
    // once disabled it breaks and drops its guard — even with the
    // client body still open, the slot must be released.
    fx.db.disable_user(fx.alice_id, true).await.unwrap();
    wait_global(&fx.state, 0).await;
    assert_eq!(fx.state.sse_counts(fx.alice_id), (0, 0));
    drop(body);
}
