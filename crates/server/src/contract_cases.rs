//! Shared byte-identity case helpers for `contract_notfound_tests`.

use axum::Router;
use axum::http::{StatusCode, header};

use crate::contract_client::{get_with_cookie, send};
use crate::contract_map::NONEXISTENT_UUID;
use crate::contract_spec::assert_problem;

pub(crate) async fn assert_download_404_cases(
    app: Router,
    cookie: &str,
    ref_404: &[u8],
    bob_book: &str,
    alice_book: &str,
) {
    // Invisible book + file, cross-book swap, nonexistent
    // ids: all the reference 404, with no Content-Disposition.
    for uri in [
        format!("/api/v1/books/{alice_book}/files/999999/download"),
        format!("/api/v1/books/{bob_book}/files/{}/download", 999999),
        format!("/api/v1/books/{NONEXISTENT_UUID}/files/999999/download"),
        format!("/api/v1/books/{bob_book}/files/abc/download"),
    ] {
        let (s, h, b) = get_with_cookie(app.clone(), &uri, Some(cookie)).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(&b, ref_404, "{uri}: invisible must be byte-identical");
        assert!(h.get("content-disposition").is_none(), "{uri}");
        assert!(
            h.get(header::CONTENT_LENGTH).is_none() || b == ref_404,
            "{uri}"
        );
    }
}

pub(crate) async fn assert_opds_404_cases(
    app: Router,
    cookie: &str,
    own_coll: &str,
    alice_coll: &str,
    ref_404: &[u8],
) {
    let (s, _, _) = get_with_cookie(
        app.clone(),
        &format!("/opds/collections/{own_coll}"),
        Some(cookie),
    )
    .await;
    // bob sees own collection (sanity: 200).
    assert_eq!(s, StatusCode::OK, "own collection must serve");
    let (s, _, b) = get_with_cookie(
        app.clone(),
        &format!("/opds/collections/{NONEXISTENT_UUID}"),
        Some(cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "acquisition nonexistent");
    assert_eq!(&b, ref_404, "acquisition nonexistent: byte-identical");
    let (s, _, b) = get_with_cookie(
        app.clone(),
        &format!("/opds/collections/{alice_coll}"),
        Some(cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "acquisition invisible");
    assert_eq!(&b, ref_404, "acquisition invisible: byte-identical");
}

pub(crate) async fn assert_shelf_write_404_cases(
    app: Router,
    bob_cookie: &str,
    alice_shelf: &str,
    bob_shelf: &str,
    alice_book: &str,
    ref_404: &[u8],
) {
    for method in ["GET", "DELETE"] {
        let (s, _, b) = send(
            app.clone(),
            method,
            &format!("/api/v1/shelves/{alice_shelf}"),
            Some(bob_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(
            s,
            StatusCode::NOT_FOUND,
            "{}",
            &format!("shelf {method} foreign")
        );
        assert_eq!(
            &b,
            ref_404,
            "byte-identical to reference 404: {}",
            &format!("shelf {method} foreign")
        );
        let (s, _, b) = send(
            app.clone(),
            method,
            &format!("/api/v1/shelves/{NONEXISTENT_UUID}"),
            Some(bob_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(
            s,
            StatusCode::NOT_FOUND,
            "{}",
            &format!("shelf {method} nonexistent")
        );
        assert_eq!(
            &b,
            ref_404,
            "byte-identical to reference 404: {}",
            &format!("shelf {method} nonexistent")
        );
    }
    // 6) Shelf add-book: foreign shelf, invisible book, nonexistent book.
    let body = serde_json::json!({"book_uuid": alice_book}).to_string();
    let (s, _, b) = send(
        app.clone(),
        "POST",
        &format!("/api/v1/shelves/{alice_shelf}/books"),
        Some(bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "{}",
        "shelf add-book foreign shelf"
    );
    assert_eq!(
        &b, ref_404,
        "byte-identical to reference 404: {}",
        "shelf add-book foreign shelf"
    );
    for (label, candidate) in [
        ("invisible book", alice_book),
        ("nonexistent book", NONEXISTENT_UUID),
    ] {
        let body = serde_json::json!({"book_uuid": candidate}).to_string();
        let (s, _, b) = send(
            app.clone(),
            "POST",
            &format!("/api/v1/shelves/{bob_shelf}/books"),
            Some(bob_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::NOT_FOUND,
            "{}",
            &format!("shelf add-book {label}")
        );
        assert_eq!(
            &b,
            ref_404,
            "byte-identical to reference 404: {}",
            &format!("shelf add-book {label}")
        );
    }
}

pub(crate) async fn assert_bulk_404_symmetry(
    app: Router,
    bob_cookie: &str,
    bob_book: &str,
    alice_book: &str,
    nonexistent: &str,
    spec: &serde_json::Value,
) {
    // 422 not_editable, generic, no uuid named, identical for invisible vs nonexistent.
    let batch = |other: &str| {
        serde_json::json!({
            "uuids": [bob_book, other],
            "patch": {"language": "de"}
        })
        .to_string()
    };
    let (s1, h1, b1) = send(
        app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(bob_cookie),
        None,
        Some(&batch(alice_book)),
    )
    .await;
    let (s2, _, b2) = send(
        app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(bob_cookie),
        None,
        Some(&batch(nonexistent)),
    )
    .await;
    assert_eq!(s1, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(s2, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(b1, b2, "bulk invisible vs nonexistent must be identical");
    let v = assert_problem(spec, &h1, &b1, s1);
    assert_eq!(v["title"], "not_editable");
    let text = String::from_utf8_lossy(&b1);
    for uuid in [alice_book, nonexistent, bob_book] {
        assert!(!text.contains(uuid), "422 must never name a uuid: {text}");
    }
}
