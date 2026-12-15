//! Merge-suggestion storage tests: grouping, idempotency, visibility.

use crate::storage_tests::test_db;
use lgl_core::CollectionMode;

async fn book_with_file(
    db: &crate::Db,
    coll_id: i64,
    title: &str,
    title_sort: &str,
    author: Option<&str>,
    scheme: Option<(&str, &str)>,
) -> crate::BookRow {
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
    db.insert_file(
        book.id,
        coll_id,
        &format!("{}.epub", book.uuid),
        &format!("{}.epub", book.uuid),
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

#[tokio::test]
async fn identifier_grouping_normalizes_isbn() {
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    book_with_file(&db, c.id, "T1", "t1", None, Some(("isbn", "978-0-13"))).await;
    book_with_file(&db, c.id, "T2", "t2", None, Some(("ISBN", "978013"))).await;
    book_with_file(&db, c.id, "T3", "t3", None, Some(("isbn", "9780-14"))).await;
    assert_eq!(db.generate_merge_suggestions().await.unwrap(), 1);
    let u = db.create_user("u", None, "h", "user").await.unwrap();
    db.grant_access(c.id, u.id, "read", None).await.unwrap();
    let (groups, total) = db
        .list_visible_suggestions(u.id, false, 50, 0)
        .await
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(groups[0].suggestion.reason, "identifier");
    assert_eq!(groups[0].suggestion.score, crate::IDENTIFIER_SCORE);
    assert_eq!(groups[0].books.len(), 2);
}

#[tokio::test]
async fn title_author_grouping_and_ordering() {
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    // "The Hobbit" via sort_key == "hobbit, the" for both; case/punct differ.
    book_with_file(
        &db,
        c.id,
        "The Hobbit",
        "hobbit, the",
        Some("J.R.R. Tolkien"),
        None,
    )
    .await;
    book_with_file(
        &db,
        c.id,
        "The Hobbit",
        "hobbit, the",
        Some("j r r tolkien"),
        None,
    )
    .await;
    // Same title, different author: no group.
    book_with_file(&db, c.id, "The Hobbit", "hobbit, the", Some("Other"), None).await;
    // No author: no title_author group.
    book_with_file(&db, c.id, "Lonely", "lonely", None, None).await;
    assert_eq!(db.generate_merge_suggestions().await.unwrap(), 1);
    let u = db.create_user("u", None, "h", "user").await.unwrap();
    db.grant_access(c.id, u.id, "read", None).await.unwrap();
    let (groups, total) = db
        .list_visible_suggestions(u.id, false, 50, 0)
        .await
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(groups[0].suggestion.reason, "title_author");
    assert_eq!(groups[0].suggestion.score, crate::TITLE_AUTHOR_SCORE);
    assert_eq!(groups[0].books.len(), 2);
    // Rename one member: its title_sort changes, the group prunes on
    // the next generation (ordering follows the stored sort keys).
    let first = &groups[0].books[0];
    sqlx::query("UPDATE books SET title_sort = 'renamed' WHERE id = ?")
        .bind(first.id)
        .execute(db.pool())
        .await
        .unwrap();
    assert_eq!(db.generate_merge_suggestions().await.unwrap(), 0);
    let (groups, total) = db
        .list_visible_suggestions(u.id, false, 50, 0)
        .await
        .unwrap();
    assert_eq!(total, 0);
    assert!(groups.is_empty());
}

#[tokio::test]
async fn generation_is_idempotent_and_respects_dismiss() {
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    book_with_file(&db, c.id, "T1", "t1", None, Some(("ocaid", "x1"))).await;
    book_with_file(&db, c.id, "T2", "t2", None, Some(("ocaid", "x1"))).await;
    assert_eq!(db.generate_merge_suggestions().await.unwrap(), 1);
    // Re-run: same count, single row, no duplicate members.
    assert_eq!(db.generate_merge_suggestions().await.unwrap(), 1);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM merge_suggestions")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 1);
    let m: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM merge_suggestion_members")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(m, 2);
    // Dismiss: the tombstone survives a re-run.
    let id: i64 = sqlx::query_scalar("SELECT id FROM merge_suggestions")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(db.dismiss_suggestion(id).await.unwrap());
    let state: String = sqlx::query_scalar("SELECT state FROM merge_suggestions WHERE id = ?")
        .bind(id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(state, "dismissed");
    assert_eq!(db.generate_merge_suggestions().await.unwrap(), 1);
    let state: String = sqlx::query_scalar("SELECT state FROM merge_suggestions WHERE id = ?")
        .bind(id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(state, "dismissed", "dismissed rows are never resurrected");
}

#[tokio::test]
async fn invisible_member_hides_whole_group() {
    let (_dir, db) = test_db().await;
    let c1 = db
        .create_collection("c1", "/tmp1", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let c2 = db
        .create_collection("c2", "/tmp2", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    book_with_file(&db, c1.id, "T1", "t1", None, Some(("isbn", "978"))).await;
    book_with_file(&db, c2.id, "T2", "t2", None, Some(("isbn", "978"))).await;
    assert_eq!(db.generate_merge_suggestions().await.unwrap(), 1);
    let alice = db.create_user("alice", None, "h", "user").await.unwrap();
    let bob = db.create_user("bob", None, "h", "user").await.unwrap();
    db.grant_access(c1.id, alice.id, "read", None)
        .await
        .unwrap();
    db.grant_access(c2.id, bob.id, "read", None).await.unwrap();
    // Strict: alice sees one member only, so the group hides entirely
    // (no count/existence leak) — same for bob. Admin sees both.
    let (groups, total) = db
        .list_visible_suggestions(alice.id, false, 50, 0)
        .await
        .unwrap();
    assert_eq!(total, 0);
    assert!(groups.is_empty());
    let (_groups, total) = db
        .list_visible_suggestions(bob.id, false, 50, 0)
        .await
        .unwrap();
    assert_eq!(total, 0);
    let (groups, total) = db.list_visible_suggestions(0, true, 50, 0).await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(groups[0].books.len(), 2);
}

#[tokio::test]
async fn hidden_and_missing_books_are_excluded() {
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let a = book_with_file(&db, c.id, "T1", "t1", None, Some(("isbn", "978"))).await;
    let b = book_with_file(&db, c.id, "T2", "t2", None, Some(("isbn", "978"))).await;
    // A hidden loser (merged) no longer qualifies.
    db.set_book_hidden(b.id, true).await.unwrap();
    let _ = a;
    assert_eq!(db.generate_merge_suggestions().await.unwrap(), 0);
    // A book whose only file is missing does not qualify either.
    let cc = db
        .create_collection("c2", "/tmp2", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let m = book_with_file(&db, cc.id, "T3", "t3", None, Some(("isbn", "979"))).await;
    let missing_book = book_with_file(&db, cc.id, "T4", "t4", None, Some(("isbn", "979"))).await;
    let file_id: i64 = sqlx::query_scalar("SELECT id FROM book_files WHERE book_id = ?")
        .bind(missing_book.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    db.mark_missing(&[file_id]).await.unwrap();
    let _ = m;
    assert_eq!(db.generate_merge_suggestions().await.unwrap(), 0);
}
