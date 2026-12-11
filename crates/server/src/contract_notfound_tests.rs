//! Invisible-vs-nonexistent byte-identity contract test.

use axum::http::StatusCode;

use crate::contract_cases::{
    assert_bulk_404_symmetry, assert_download_404_cases, assert_opds_404_cases,
    assert_shelf_write_404_cases,
};
use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_map::NONEXISTENT_UUID;
use crate::contract_spec::*;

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

    // 2) Download: via helper.
    assert_download_404_cases(
        fx.app.clone(),
        &fx.bob_cookie,
        &ref_404,
        &fx.bob_book_uuid,
        &fx.alice_book_uuid,
    )
    .await;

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

    // 4) OPDS acquisition: via helper (invisible vs nonexistent).
    let alice_coll_uuid = collection_uuid_of(fx.app.clone(), &fx.alice_cookie).await;
    assert_opds_404_cases(
        fx.app.clone(),
        &fx.bob_cookie,
        &fx.bob_coll_uuid,
        &alice_coll_uuid,
        &ref_404,
    )
    .await;

    // 5-6) Shelves: creates + write-case helper.
    let shelf_uuid = create_shelf(fx.app.clone(), &fx.alice_cookie, "Alice Shelf").await;
    let bob_shelf = create_shelf(fx.app.clone(), &fx.bob_cookie, "Bob Shelf").await;
    assert_shelf_write_404_cases(
        fx.app.clone(),
        &fx.bob_cookie,
        &shelf_uuid,
        &bob_shelf,
        &fx.alice_book_uuid,
        &ref_404,
    )
    .await;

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

    // 8) Bulk edit: via helper.
    assert_bulk_404_symmetry(
        fx.app.clone(),
        &fx.bob_cookie,
        &fx.bob_book_uuid,
        &fx.alice_book_uuid,
        NONEXISTENT_UUID,
        &spec,
    )
    .await;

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
