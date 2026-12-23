//! CLI admin tests: users, tokens, shares, scan/worker.

use crate::cli_test_support::test_db;
use crate::cmd_helpers::{scan_enqueue, scan_inline, worker_run};
use crate::shares::{share_add, share_list, share_remove};
use crate::tokens::{token_list, token_mint, token_revoke};
use crate::users::{user_add, user_disable, user_enable, user_list};
use lgl_core::CollectionMode;

#[tokio::test]
async fn user_add_list_disable_roundtrip() {
    let (_dir, db, data_dir) = test_db().await;
    let u1 = user_add(&db, &data_dir, "alice", false, None, "longpassword123")
        .await
        .unwrap();
    assert_eq!(u1.username, "alice");
    assert_eq!(u1.role, "admin");
    let u2 = user_add(&db, &data_dir, "bob", true, Some("Bob"), "longpassword456")
        .await
        .unwrap();
    assert_eq!(u2.role, "admin");
    let u3 = user_add(&db, &data_dir, "carol", false, None, "longpassword789")
        .await
        .unwrap();
    assert_eq!(u3.role, "user");
    let list = user_list(&db, &data_dir).await.unwrap();
    assert_eq!(list.len(), 3);
    user_disable(&db, &data_dir, "carol").await.unwrap();
    assert!(db.get_user_by_name("carol").await.unwrap().disabled);
    user_enable(&db, &data_dir, "carol").await.unwrap();
    assert!(!db.get_user_by_name("carol").await.unwrap().disabled);
    assert!(user_disable(&db, &data_dir, "ghost").await.is_err());
    assert!(
        user_add(&db, &data_dir, "", false, None, "longpassword123")
            .await
            .is_err()
    );
    assert!(
        user_add(&db, &data_dir, "dave", false, None, "short")
            .await
            .is_err()
    );
    let long_name = "x".repeat(65);
    assert!(
        user_add(&db, &data_dir, &long_name, false, None, "longpassword123")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn token_mint_list_revoke_roundtrip() {
    let (_dir, db, data_dir) = test_db().await;
    user_add(&db, &data_dir, "alice", true, None, "longpassword123")
        .await
        .unwrap();
    let (row, presented) = token_mint(
        &db,
        &data_dir,
        "alice",
        "my-token",
        &["read".to_string(), "write".to_string()],
        None,
    )
    .await
    .unwrap();
    assert_eq!(row.name, "my-token");
    let prefix = row.prefix.clone().unwrap();
    let stored = db.get_token_by_prefix(&prefix).await.unwrap().unwrap();
    assert_eq!(stored.id, row.id);
    let body = presented.strip_prefix("lgl_").unwrap();
    assert!(lgl_auth::secret_matches(body, &stored.token_hash));
    let toks = token_list(&db, &data_dir, "alice").await.unwrap();
    assert_eq!(toks.len(), 1);
    assert_eq!(toks[0].name, "my-token");
    token_revoke(&db, &data_dir, row.id).await.unwrap();
    assert!(db.get_token_by_prefix(&prefix).await.unwrap().is_none());
    assert!(
        token_mint(&db, &data_dir, "alice", "bad", &["admin".to_string()], None)
            .await
            .is_err()
    );
    assert!(
        token_mint(&db, &data_dir, "ghost", "x", &["read".to_string()], None)
            .await
            .is_err()
    );
    let (row2, _) = token_mint(
        &db,
        &data_dir,
        "alice",
        "expiring",
        &["read".to_string()],
        Some(7),
    )
    .await
    .unwrap();
    assert!(row2.expires_at.is_some());
    let (row3, _) = token_mint(
        &db,
        &data_dir,
        "alice",
        "forever",
        &["read".to_string()],
        None,
    )
    .await
    .unwrap();
    assert!(row3.expires_at.is_none());
    let defaulted = token_mint(&db, &data_dir, "alice", "defaulted", &[], None)
        .await
        .unwrap();
    assert!(defaulted.0.scopes.contains("read"));
}

#[tokio::test]
async fn share_add_list_remove() {
    let (_dir, db, data_dir) = test_db().await;
    user_add(&db, &data_dir, "alice", true, None, "longpassword123")
        .await
        .unwrap();
    user_add(&db, &data_dir, "bob", false, None, "longpassword456")
        .await
        .unwrap();
    let root = data_dir.join("lib");
    std::fs::create_dir_all(&root).unwrap();
    db.create_collection(
        "main",
        root.to_str().unwrap(),
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    share_add(&db, &data_dir, "main", "bob", "read")
        .await
        .unwrap();
    let members = share_list(&db, &data_dir, "main").await.unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].username, "bob");
    assert_eq!(members[0].level, "read");
    share_add(&db, &data_dir, "main", "bob", "write")
        .await
        .unwrap();
    let members = share_list(&db, &data_dir, "main").await.unwrap();
    assert_eq!(members[0].level, "write");
    share_remove(&db, &data_dir, "main", "bob").await.unwrap();
    let members = share_list(&db, &data_dir, "main").await.unwrap();
    assert!(members.is_empty());
    share_remove(&db, &data_dir, "main", "bob").await.unwrap();
    assert!(
        share_add(&db, &data_dir, "main", "bob", "admin")
            .await
            .is_err()
    );
    assert!(
        share_add(&db, &data_dir, "nope", "bob", "read")
            .await
            .is_err()
    );
    assert!(
        share_add(&db, &data_dir, "main", "ghost", "read")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn scan_enqueue_and_worker_reindex_drains() {
    let (_dir, db, data_dir) = test_db().await;
    let root = data_dir.join("lib");
    std::fs::create_dir_all(&root).unwrap();
    db.create_collection(
        "main",
        root.to_str().unwrap(),
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    let job = scan_enqueue(&db, &data_dir, "main", false).await.unwrap();
    assert_eq!(job.kind, "scan_collection");
    assert_eq!(job.state, "queued");
    assert_eq!(job.idempotency_key, "scan_collection:main");
    let reindex_job = db
        .enqueue_job("reindex", "reindex:main", "{}", 0, 3, 0, None)
        .await
        .unwrap();
    assert_eq!(reindex_job.state, "queued");
    let n = worker_run(
        &db,
        &data_dir,
        false,
        true,
        vec!["reindex".to_string()],
        300,
    )
    .await
    .unwrap();
    assert_eq!(n, 1);
    assert_eq!(db.get_job(reindex_job.id).await.unwrap().state, "done");
    assert_eq!(db.get_job(job.id).await.unwrap().state, "queued");
    let n2 = worker_run(
        &db,
        &data_dir,
        false,
        true,
        vec!["scan_collection".to_string()],
        300,
    )
    .await
    .unwrap();
    assert_eq!(n2, 1);
    assert_eq!(db.get_job(job.id).await.unwrap().state, "done");
    assert!(
        worker_run(
            &db,
            &data_dir,
            false,
            true,
            vec!["unknown".to_string()],
            300
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn scan_inline_force_breaks_held_lock_and_unknown_keeps_error() {
    let (_dir, db, data_dir) = test_db().await;
    let root = data_dir.join("lib");
    std::fs::create_dir_all(&root).unwrap();
    let coll = db
        .create_collection(
            "main",
            root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    // Without force, a held lock fails with the --force hint.
    db.claim_scan(coll.id).await.unwrap();
    let err = scan_inline(&db, &data_dir, "main", false, false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("--force"), "{err}");
    assert!(err.to_string().contains("locked until"), "{err}");
    // With force, the held lock is broken and the scan completes.
    let rep = scan_inline(&db, &data_dir, "main", false, true)
        .await
        .unwrap();
    assert_eq!(rep.added, 0);
    // Force with no held lock is silent-but-successful (scan completes).
    let rep2 = scan_inline(&db, &data_dir, "main", false, true)
        .await
        .unwrap();
    assert_eq!(rep2.added, 0);
    // Force on an unknown collection keeps the scan_collection error.
    assert!(
        scan_inline(&db, &data_dir, "ghost", false, true)
            .await
            .is_err()
    );
}
