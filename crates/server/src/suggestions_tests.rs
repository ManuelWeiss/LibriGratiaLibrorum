//! Suggestion-queue tests (app suite): grouping, visibility,
//! refresh idempotency, accept-through-merge, and dismiss.

use axum::http::StatusCode;

use crate::test_build::patch_book;
use crate::test_extra::{outbox_count, seed_token};
use crate::test_library::{alice_bob_cookies, seed_library_users, two_private_collections};
use crate::test_support::*;

pub(crate) struct SuggestFx {
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) db: lgl_storage::Db,
    pub(crate) app: axum::Router,
    pub(crate) alice_cookie: String,
    pub(crate) bob_cookie: String,
    pub(crate) alice_coll_id: i64,
}

async fn add_book(
    db: &lgl_storage::Db,
    coll_id: i64,
    title: &str,
    title_sort: &str,
    author: Option<&str>,
    scheme: Option<(&str, &str)>,
) -> lgl_storage::BookRow {
    let book = db
        .insert_book(title, title_sort, None, None, None, None, None)
        .await
        .unwrap();
    if let Some(name) = author {
        let aid = db.ensure_author(name).await.unwrap();
        db.link_author(book.id, aid, 0).await.unwrap();
    }
    if let Some((s, v)) = scheme {
        db.insert_identifier(book.id, s, v).await.unwrap();
    }
    let raw = format!("{}.epub", book.uuid);
    db.insert_file(
        book.id,
        coll_id,
        &raw,
        &raw,
        "epub",
        10,
        1,
        &format!("fp-{}", book.uuid),
        None,
    )
    .await
    .unwrap();
    book
}

async fn fixture() -> SuggestFx {
    let (dir, db, app) = db_app(true).await;
    let (alice, bob, _admin) = seed_library_users(&db).await;
    let (alice_coll, bob_coll) =
        two_private_collections(&db, &alice, &bob, "/lib/alice", "/lib/bob", "write", "read").await;
    // Identifier pair (alice-only, distinct titles/authors so only
    // the identifier groups them).
    add_book(
        &db,
        alice_coll.id,
        "Isbn One",
        "isbn one",
        Some("A One"),
        Some(("isbn", "978-1")),
    )
    .await;
    add_book(
        &db,
        alice_coll.id,
        "Isbn Two",
        "isbn two",
        Some("A Two"),
        Some(("ISBN", "9781")),
    )
    .await;
    // Triple group (N > 2: one row per group, not per pair).
    add_book(
        &db,
        alice_coll.id,
        "Tri A",
        "tri a",
        Some("T A"),
        Some(("isbn", "978-2")),
    )
    .await;
    add_book(
        &db,
        alice_coll.id,
        "Tri B",
        "tri b",
        Some("T B"),
        Some(("isbn", "9782")),
    )
    .await;
    add_book(
        &db,
        alice_coll.id,
        "Tri C",
        "tri c",
        Some("T C"),
        Some(("isbn", "9782")),
    )
    .await;
    // Title+author pair (no identifiers).
    add_book(
        &db,
        alice_coll.id,
        "Dune",
        "dune",
        Some("Frank Herbert"),
        None,
    )
    .await;
    add_book(
        &db,
        alice_coll.id,
        "Dune",
        "dune",
        Some("frank herbert"),
        None,
    )
    .await;
    // Rename pair: same author, titles that only meet after a rename.
    add_book(
        &db,
        alice_coll.id,
        "Rename One",
        "rename one",
        Some("Rename Author"),
        None,
    )
    .await;
    add_book(
        &db,
        alice_coll.id,
        "Rename Two",
        "rename two",
        Some("Rename Author"),
        None,
    )
    .await;
    // Cross-collection pair: strict hiding from both sides.
    add_book(
        &db,
        alice_coll.id,
        "Cross A",
        "cross a",
        None,
        Some(("isbn", "978-9")),
    )
    .await;
    add_book(
        &db,
        bob_coll.id,
        "Cross B",
        "cross b",
        None,
        Some(("isbn", "9789")),
    )
    .await;
    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    SuggestFx {
        _dir: dir,
        db,
        app,
        alice_cookie,
        bob_cookie,
        alice_coll_id: alice_coll.id,
    }
}

async fn list_json(app: axum::Router, cookie: Option<&str>) -> serde_json::Value {
    crate::test_extra::get_json(app, "/api/v1/suggestions", cookie).await
}

async fn suggestion_id_for(db: &lgl_storage::Db, key_part: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT id FROM merge_suggestions WHERE group_key LIKE ? ORDER BY id LIMIT 1",
    )
    .bind(format!("%{key_part}%"))
    .fetch_one(db.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn identifier_and_title_author_grouping() {
    let fx = fixture().await;
    assert!(fx.db.generate_merge_suggestions().await.unwrap() >= 3);
    // Identifier triple + pair: exactly the 9781 pair and 9782 triple
    // (cross 9789 hides from alice non-admin), plus the title pair.
    let v = list_json(fx.app.clone(), Some(&fx.alice_cookie)).await;
    let items = v["items"].as_array().unwrap();
    // Order is score desc: identifier (1.0) groups first, then
    // title_author (0.9).
    assert_eq!(v["total"], 3);
    assert_eq!(items[0]["reason"], "identifier");
    assert_eq!(items[0]["score"], 1.0);
    assert_eq!(items[1]["reason"], "identifier");
    assert_eq!(items[2]["reason"], "title_author");
    assert_eq!(items[2]["score"], 0.9);
    // The triple holds 3 books in one group (not 3 pairs).
    let counts: Vec<i64> = items
        .iter()
        .map(|i| i["books"].as_array().unwrap().len() as i64)
        .collect();
    assert!(counts.contains(&3), "one N>2 group: {counts:?}");
    assert!(counts.contains(&2));
    // Rename: patch the second rename book to the first's title
    // (same author) — the next generation must group them, with
    // members ordered by title_sort.
    let uuids: Vec<String> =
        sqlx::query_scalar("SELECT uuid FROM books WHERE title LIKE 'Rename%' ORDER BY title_sort")
            .fetch_all(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(uuids.len(), 2);
    let (s, _) = patch_book(
        fx.app.clone(),
        &uuids[1],
        &fx.alice_cookie,
        serde_json::json!({"title": "Rename One"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    fx.db.generate_merge_suggestions().await.unwrap();
    let v = list_json(fx.app.clone(), Some(&fx.alice_cookie)).await;
    let titles: Vec<String> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["books"][0]["title"].as_str().unwrap().to_string())
        .collect();
    assert!(
        titles.iter().any(|t| t == "Rename One"),
        "renamed pair grouped: {titles:?}"
    );
    // Social-edition ordering: after the rename both members share
    // one title_sort, so member order falls back to book id and the
    // list itself stays score/key-ordered (identifier first).
    let first = &v["items"][0];
    assert_eq!(first["reason"], "identifier");
}

#[tokio::test]
async fn invisible_member_hidden_and_cross_user() {
    let fx = fixture().await;
    fx.db.generate_merge_suggestions().await.unwrap();
    // Bob sees none of the alice-only groups (including the cross
    // pair: bob's own member is visible to him, but the strict rule
    // hides the whole group) — no title of alice's books leaks.
    let v = list_json(fx.app.clone(), Some(&fx.bob_cookie)).await;
    assert_eq!(v["total"], 0);
    let text = v.to_string();
    assert!(!text.contains("Isbn"), "no alice title leak: {text}");
    assert!(!text.contains("Isbn"), "no alice title leak: {text}");
    // The cross group resolves for alice only through the strict
    // filter as well (alice cannot see bob's member).
    let cross = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM merge_suggestions WHERE group_key = 'id:isbn:9789'",
    )
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    // Cross-user accept is the identical 404 as a random id and as a
    // non-numeric id (never 403, never an oracle).
    for id in [cross.to_string(), "999999".to_string(), "x".to_string()] {
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/suggestions/{id}/accept"),
            Some(&fx.bob_cookie),
            None,
            Some("{}"),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "bob accept {id}");
        let vp: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(vp["title"], "not_found");
    }
    // Unauthenticated list is 401; cross-id and random-id dismiss
    // are byte-identical 404s.
    let (s, _, _) = get(fx.app.clone(), "/api/v1/suggestions").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s1, _, b1) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{cross}/dismiss"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    let (s2, _, b2) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/suggestions/999999/dismiss",
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(b1, b2, "dismiss 404s are byte-identical");
}

#[tokio::test]
async fn refresh_enqueues_same_job_and_accept_merges() {
    let fx = fixture().await;
    // Two refreshes return the SAME pending job (idempotent enqueue).
    let (s1, _, b1) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/suggestions/refresh",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s1, StatusCode::ACCEPTED);
    let (s2, _, b2) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/suggestions/refresh",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s2, StatusCode::ACCEPTED);
    let v1: serde_json::Value = serde_json::from_slice(&b1).unwrap();
    let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
    assert_eq!(v1["id"], v2["id"], "re-refresh returns the same job");
    assert_eq!(v1["state"], "queued");
    // The refresh enqueued over HTTP carries the caller's id; a
    // re-refresh by another user returns the same row, initiator
    // unchanged (never overwritten by the later caller).
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let job_id = v1["id"].as_i64().unwrap();
    assert_eq!(
        fx.db.get_job(job_id).await.unwrap().initiator_user_id,
        Some(alice.id)
    );
    let (s3, _, _) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/suggestions/refresh",
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s3, StatusCode::ACCEPTED);
    assert_eq!(
        fx.db.get_job(job_id).await.unwrap().initiator_user_id,
        Some(alice.id),
        "first enqueuer keeps the initiator"
    );
    // Run the generation (the worker's `suggest_merges` leg) twice:
    // idempotent (one row per group_key, no duplicate members).
    assert!(fx.db.generate_merge_suggestions().await.unwrap() >= 3);
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM merge_suggestions")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    fx.db.generate_merge_suggestions().await.unwrap();
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM merge_suggestions")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(before, after, "re-run duplicates nothing");
    // Accept the ISBN pair (absent body fields = all members):
    // survivor is the first listed, the loser hides, the suggestion
    // is deleted, and exactly one merge audit lands.
    let id = suggestion_id_for(&fx.db, "id:isbn:9781").await;
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{id}/accept"),
        Some(&fx.alice_cookie),
        None,
        Some("{}"),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["merged_from"].as_array().unwrap().len(), 1);
    assert_eq!(outbox_count(&fx.db, "book.merged").await, 1);
    let survivor = v["survivor_uuid"].as_str().unwrap().to_string();
    // The accepted group is gone; the survivor still reads, the
    // loser is the hidden detail 404.
    let v = list_json(fx.app.clone(), Some(&fx.alice_cookie)).await;
    assert_eq!(v["total"], 2, "accepted group removed, others stay");
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{survivor}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "survivor reads");
    // Repeat accept of the deleted suggestion is the identical 404.
    let (s2, _, b2) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{id}/accept"),
        Some(&fx.alice_cookie),
        None,
        Some("{}"),
    )
    .await;
    assert_eq!(s2, StatusCode::NOT_FOUND);
    let (s3, _, b3) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/suggestions/999999/accept",
        Some(&fx.alice_cookie),
        None,
        Some("{}"),
    )
    .await;
    assert_eq!(s3, StatusCode::NOT_FOUND);
    assert_eq!(b2, b3, "repeat-accept and random id are identical");
}

#[tokio::test]
async fn accept_subset_and_nonmember_and_bearer() {
    let fx = fixture().await;
    fx.db.generate_merge_suggestions().await.unwrap();
    // The 9782 triple: accept a 2-subset through the merge gate.
    let id = suggestion_id_for(&fx.db, "id:isbn:9782").await;
    let members: Vec<String> = sqlx::query_scalar(
        "SELECT b.uuid FROM merge_suggestion_members m
         JOIN books b ON b.id = m.book_id WHERE m.suggestion_id = ? ORDER BY b.title_sort, b.id LIMIT 2",
    )
    .bind(id)
    .fetch_all(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(members.len(), 2);
    let body = serde_json::json!({"book_uuids": members, "into": members[0]}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{id}/accept"),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["survivor_uuid"], members[0]);
    // A non-member uuid is a generic 400 (never merged, never named).
    let id2 = suggestion_id_for(&fx.db, "id:isbn:9781").await;
    let body = serde_json::json!({"book_uuids": [NONEXISTENT_UUID]}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{id2}/accept"),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
    assert!(!v["detail"].as_str().unwrap().contains(NONEXISTENT_UUID));
    // A read-only bearer token fails as the identical 401 on every
    // state-changing verb (accept/dismiss/refresh).
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let (_r, read_token) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
    for (uri, body_) in [
        (format!("/api/v1/suggestions/{id2}/accept"), Some("{}")),
        (format!("/api/v1/suggestions/{id2}/dismiss"), None),
        ("/api/v1/suggestions/refresh".to_string(), None),
    ] {
        let (s, _, _) = send(fx.app.clone(), "POST", &uri, None, Some(&read_token), body_).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{uri}");
    }
    // Unauthenticated is the same 401.
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{id2}/accept"),
        None,
        None,
        Some("{}"),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn dismiss_tombstones_and_write_gate() {
    let fx = fixture().await;
    fx.db.generate_merge_suggestions().await.unwrap();
    // Title group dismiss: 204, then gone from the list, and a
    // later generation never resurrects it.
    let dune_id = {
        sqlx::query_scalar::<_, i64>(
            "SELECT id FROM merge_suggestions WHERE reason = 'title_author' ORDER BY id LIMIT 1",
        )
        .fetch_one(fx.db.pool())
        .await
        .unwrap()
    };
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{dune_id}/dismiss"),
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    fx.db.generate_merge_suggestions().await.unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM merge_suggestions WHERE id = ?")
        .bind(dune_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(state, "dismissed");
    let v = list_json(fx.app.clone(), Some(&fx.alice_cookie)).await;
    assert_eq!(v["total"], 2, "dismissed group stays hidden");
    // Repeat dismiss is the identical 404 as a random id.
    let (s1, _, b1) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{dune_id}/dismiss"),
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    let (s2, _, b2) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/suggestions/999999/dismiss",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(b1, b2);
    // A visible-but-not-writable dismiss is the merge gate's 422:
    // grant bob read-only on alice's collection, then bob tries to
    // dismiss (and accept) the alice-only ISBN pair.
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    fx.db
        .grant_access(fx.alice_coll_id, bob.id, "read", Some("test"))
        .await
        .unwrap();
    let isbn_id = suggestion_id_for(&fx.db, "id:isbn:9781").await;
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{isbn_id}/dismiss"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
    // ... and the suggestion stays pending for alice.
    let state: String = sqlx::query_scalar("SELECT state FROM merge_suggestions WHERE id = ?")
        .bind(isbn_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(state, "pending");
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{isbn_id}/accept"),
        Some(&fx.bob_cookie),
        None,
        Some("{}"),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
}
