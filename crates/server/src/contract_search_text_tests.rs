//! Full-text body search contract tests (`GET /api/v1/search/text`).

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

async fn seed_text(fx: &Fx) {
    fx.db
        .index_file_chunks(
            fx.alice_file_id,
            "fp-Alice Zebra",
            &[lgl_storage::TextChunk {
                chapter_title: Some("Chapter One".to_string()),
                location: "t.xhtml".to_string(),
                chunk_index: 0,
                content: "Bodytextzz zebra alpha content.".to_string(),
            }],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn search_text_contract() {
    let fx = fixture().await;
    seed_text(&fx).await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search/text?q=Bodytextzz",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/search/text", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["book_title"], "Alice Zebra");
    assert_eq!(v["items"][0]["chapter_title"], "Chapter One");
    let snippet = v["items"][0]["snippet"].as_str().unwrap();
    assert!(snippet.contains("<b>"), "snippet: {snippet}");
    // Bob never sees alice's body text.
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search/text?q=Bodytextzz",
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/search/text", s, &b);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["total"], 0);
    // Missing/empty/oversized q are 400 problem+json.
    for uri in [
        "/api/v1/search/text",
        "/api/v1/search/text?q=",
        "/api/v1/search/text?q=%20%20",
        &format!("/api/v1/search/text?q={}", "x".repeat(501)),
    ] {
        let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/search/text?q=Bodytextzz", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn search_text_read_write_both_search() {
    // Fixture: alice write + bob read; both carry read scope so both
    // search (server contract).
    let fx = fixture().await;
    seed_text(&fx).await;
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search/text?q=Bodytextzz",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search/text?q=Bodytextzz",
        Some(&fx.bob_cookie),
    )
    .await;
    // Bob has no access to alice's collection: 200 with zero hits
    // (invisible, not 404/403 — search never reveals existence).
    assert_eq!(s, StatusCode::OK);
}
