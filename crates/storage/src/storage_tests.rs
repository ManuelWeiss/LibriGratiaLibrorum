//! Storage tests: FK enforcement, users/sessions/tokens, sharing, outbox, jobs, FTS.

use crate::Db;
use crate::db_err;
use crate::exec::author_sort_key;
use crate::{StorageError, check_json_blob};
use lgl_core::CollectionMode;

#[test]
fn author_sort_key_shapes() {
    // Inverted (Calibre-style "Last, First") stays verbatim.
    assert_eq!(author_sort_key("Flanagan, John"), "Flanagan, John");
    assert_eq!(author_sort_key("  Flanagan, John  "), "Flanagan, John");
    // Plain: last token moves first, remainder keeps order.
    assert_eq!(author_sort_key("John Flanagan"), "Flanagan John");
    assert_eq!(author_sort_key("Mary Ann Smith"), "Smith Mary Ann");
    assert_eq!(author_sort_key("Jean Luc Picard"), "Picard Jean Luc");
    // Single word.
    assert_eq!(author_sort_key("Plato"), "Plato");
    // Extra whitespace collapses in the plain form.
    assert_eq!(author_sort_key("  John   Flanagan  "), "Flanagan John");
    assert_eq!(author_sort_key("Mary   Ann    Smith"), "Smith Mary Ann");
    // Case is preserved.
    assert_eq!(author_sort_key("john flanagan"), "flanagan john");
    assert_eq!(author_sort_key("FLANAGAN, JOHN"), "FLANAGAN, JOHN");
    // Empty / whitespace-only yields an empty key.
    assert_eq!(author_sort_key(""), "");
    assert_eq!(author_sort_key("   "), "");
}

#[tokio::test]
async fn ensure_author_writes_surname_sort() {
    let (_dir, db) = test_db().await;
    db.ensure_author("Flanagan, John").await.unwrap();
    db.ensure_author("John Flanagan").await.unwrap();
    db.ensure_author("Plato").await.unwrap();
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT name, sort FROM authors ORDER BY name")
            .fetch_all(db.pool())
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![
            ("Flanagan, John".to_string(), "Flanagan, John".to_string()),
            ("John Flanagan".to_string(), "Flanagan John".to_string()),
            ("Plato".to_string(), "Plato".to_string()),
        ]
    );
}

pub(crate) async fn test_db() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("test.sqlite")).await.unwrap();
    (dir, db)
}

#[tokio::test]
async fn foreign_keys_are_enforced() {
    let (_dir, db) = test_db().await;
    // book_files references books + collections: both missing -> must fail.
    let err = sqlx::query(
        "INSERT INTO book_files (uuid, book_id, collection_id, rel_path_raw,
                                     rel_path_norm, format, size, mtime_ns, fingerprint)
             VALUES ('x', 999, 999, 'a.epub', 'a.epub', 'epub', 1, 1, 'fp')",
    )
    .execute(db.pool())
    .await
    .unwrap_err();
    assert!(matches!(db_err(err), StorageError::Db(_)));
}

#[tokio::test]
async fn norm_collisions_conflict() {
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let b = db
        .insert_book("T", "t", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(b.id, c.id, "a.epub", "n", "epub", 1, 1, "fp", None)
        .await
        .unwrap();
    // Same norm, different raw -> UNIQUE(collection_id, rel_path_norm).
    let err = db
        .insert_file(b.id, c.id, "b.epub", "n", "epub", 1, 1, "fp", None)
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::Conflict(_)));
}

#[tokio::test]
async fn scan_lock_is_exclusive() {
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let g1 = db.claim_scan(c.id).await.unwrap();
    assert!(matches!(
        db.claim_scan(c.id).await,
        Err(StorageError::Conflict(_))
    ));
    db.release_scan(c.id, "Completed").await.unwrap();
    let g2 = db.claim_scan(c.id).await.unwrap();
    assert_eq!(g2, g1 + 1);
}

#[tokio::test]
async fn scan_lock_conflict_message_names_locked_until() {
    // Pre-existing seam positive control: claim a lock, kill without
    // release, the next claim must name when the lease expires.
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    db.claim_scan(c.id).await.unwrap();
    let err = db.claim_scan(c.id).await.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("locked until"),
        "conflict must name locked_until: {msg}"
    );
    assert!(msg.contains("scan already in progress"), "{msg}");
}

#[tokio::test]
async fn clear_scan_lock_round_trip_and_idempotent() {
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    // No row yet: get is None, clear is false (never errors).
    assert!(db.get_scan_lock(c.id).await.unwrap().is_none());
    assert!(!db.clear_scan_lock(c.id).await.unwrap());
    // Claim, then get sees held.
    db.claim_scan(c.id).await.unwrap();
    let held = db.get_scan_lock(c.id).await.unwrap().unwrap();
    assert_eq!(held.collection, "c");
    assert!(held.lock_held);
    assert!(held.locked_until.is_some());
    assert_eq!(held.generation, 1);
    // Clear breaks it and stamps released-by-admin.
    assert!(db.clear_scan_lock(c.id).await.unwrap());
    let cleared = db.get_scan_lock(c.id).await.unwrap().unwrap();
    assert!(!cleared.lock_held);
    assert_eq!(cleared.locked_until, None);
    assert_eq!(cleared.last_outcome.as_deref(), Some("released-by-admin"));
    // Idempotent: second clear is false.
    assert!(!db.clear_scan_lock(c.id).await.unwrap());
    // And a fresh claim now succeeds.
    db.claim_scan(c.id).await.unwrap();
    db.release_scan(c.id, "Completed").await.unwrap();
}

#[tokio::test]
async fn list_scan_locks_covers_every_collection_and_expired_reads_idle() {
    let (_dir, db) = test_db().await;
    let a = db
        .create_collection("aaa", "/tmp/a", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let b = db
        .create_collection("bbb", "/tmp/b", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    // No scanner_state rows: both idle with generation 0 / nulls.
    let rows = db.list_scan_locks().await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].collection, "aaa");
    assert_eq!(rows[0].generation, 0);
    assert_eq!(rows[0].locked_until, None);
    assert!(!rows[0].lock_held);
    assert_eq!(rows[0].last_outcome, None);
    assert_eq!(rows[0].updated_at, None);
    // Claim on aaa: held; bbb untouched.
    db.claim_scan(a.id).await.unwrap();
    let rows = db.list_scan_locks().await.unwrap();
    assert!(rows[0].lock_held);
    assert!(!rows[1].lock_held);
    // Expire aaa's lease in SQL: reads as NOT held, clear is false.
    sqlx::query("UPDATE scanner_state SET locked_until = datetime('now', '-1 minute') WHERE collection_id = ?")
        .bind(a.id)
        .execute(db.pool())
        .await
        .unwrap();
    let rows = db.list_scan_locks().await.unwrap();
    assert!(!rows[0].lock_held, "expired lease reads idle: {rows:?}");
    assert!(rows[0].locked_until.is_some(), "raw string still surfaced");
    assert!(!db.clear_scan_lock(a.id).await.unwrap());
    // Claim succeeds again over the expired lease.
    db.claim_scan(a.id).await.unwrap();
    assert!(db.clear_scan_lock(a.id).await.unwrap());
    let _ = b;
}

#[tokio::test]
async fn delete_collection_conflicts_while_scan_holds_lock() {
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    db.claim_scan(c.id).await.unwrap();
    assert!(matches!(
        db.delete_collection(c.id).await,
        Err(StorageError::Conflict(_))
    ));
    assert!(db.scan_in_progress(c.id).await.unwrap());
    db.release_scan(c.id, "Completed").await.unwrap();
    assert!(db.delete_collection(c.id).await.unwrap());
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scanner_state WHERE collection_id = ?")
            .bind(c.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(rows, 0, "scanner_state cascaded with the collection");
    assert!(!db.delete_collection(c.id).await.unwrap());
}

#[tokio::test]
async fn hold_scan_lock_sets_future_locked_until() {
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    {
        let mut tx = db.transaction().await.unwrap();
        tx.hold_scan_lock(c.id).await.unwrap();
        let locked: i64 = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM scanner_state \
             WHERE collection_id = ? AND locked_until IS NOT NULL \
             AND locked_until > datetime('now'))",
        )
        .bind(c.id)
        .fetch_one(&mut *tx.tx)
        .await
        .unwrap();
        assert_eq!(locked, 1, "locked_until is in the future inside the tx");
        // A second hold fails (conditional UPDATE affects 0 rows).
        assert!(matches!(
            tx.hold_scan_lock(c.id).await,
            Err(StorageError::Conflict(_))
        ));
        tx.commit().await.unwrap();
    }
    assert!(db.scan_in_progress(c.id).await.unwrap());
    // A racing scan aborts with the existing lock-held path.
    assert!(matches!(
        db.claim_scan(c.id).await,
        Err(StorageError::Conflict(_))
    ));
    assert!(matches!(
        db.delete_collection(c.id).await,
        Err(StorageError::Conflict(_))
    ));
    db.release_scan(c.id, "Completed").await.unwrap();
    // Hold fails when a scan already holds the lock.
    db.claim_scan(c.id).await.unwrap();
    let mut tx = db.transaction().await.unwrap();
    assert!(matches!(
        tx.hold_scan_lock(c.id).await,
        Err(StorageError::Conflict(_))
    ));
    drop(tx);
    db.release_scan(c.id, "Completed").await.unwrap();
}

#[tokio::test]
async fn scan_lock_boundary_equality_is_held() {
    // Pinned held rule: `locked_until == datetime('now')` is still
    // held (`>=`), so `scan_in_progress` reports held at the exact
    // expiry second and agrees with `claim_scan` (`<` acquire).
    let (_dir, db) = test_db().await;
    let c = db
        .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    db.claim_scan(c.id).await.unwrap();
    for _ in 0..100 {
        sqlx::query(
            "UPDATE scanner_state SET locked_until = datetime('now') WHERE collection_id = ?",
        )
        .bind(c.id)
        .execute(db.pool())
        .await
        .unwrap();
        if db.scan_in_progress(c.id).await.unwrap() {
            match db.claim_scan(c.id).await {
                Err(StorageError::Conflict(_)) => return,
                Ok(_) => {
                    let expired: i64 = sqlx::query_scalar(
                        "SELECT locked_until < datetime('now') FROM scanner_state WHERE collection_id = ?",
                    )
                    .bind(c.id)
                    .fetch_one(db.pool())
                    .await
                    .unwrap();
                    if expired == 1 {
                        continue;
                    }
                    panic!("boundary held but claim succeeded while still at-or-after now");
                }
                Err(other) => panic!("unexpected claim error: {other:?}"),
            }
        }
        let (stored, now): (String, String) = sqlx::query_as(
            "SELECT locked_until, datetime('now') FROM scanner_state WHERE collection_id = ?",
        )
        .bind(c.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_ne!(
            stored, now,
            "boundary equality must be held (>= rule): scan_in_progress=false with locked_until={stored} now={now}"
        );
    }
    panic!("boundary test could not land in the same second after retries");
}

#[test]
fn json_blobs_are_validated() {
    assert!(check_json_blob(r#"{"v":1}"#, 64).is_ok());
    assert!(check_json_blob("nope", 64).is_err());
    assert!(check_json_blob(r#"{"v":1}"#, 3).is_err());
}

#[tokio::test]
async fn users_sessions_tokens() {
    let (_d, db) = test_db().await;
    let u = db
        .create_user("alice", Some("Alice"), "phc-hash", "admin")
        .await
        .unwrap();
    assert!(matches!(
        db.create_user("alice", None, "x", "user").await,
        Err(StorageError::Conflict(_)) | Err(StorageError::Db(_))
    ));
    db.create_session("hash1", "abc123", u.id, "2099-01-01", "2099-01-01", None)
        .await
        .unwrap();
    assert!(db.get_session("hash1").await.unwrap().is_some());
    db.create_session("hash-old", "def456", u.id, "2000-01-01", "2099-01-01", None)
        .await
        .unwrap();
    assert!(db.get_session("hash-old").await.unwrap().is_none());
    // Absolute expiry alone also kills the session (fail-closed when NULL
    // is modelled by an explicit past date here).
    db.create_session("hash-abs", "ghi789", u.id, "2099-01-01", "2000-01-01", None)
        .await
        .unwrap();
    assert!(db.get_session("hash-abs").await.unwrap().is_none());
    let t = db
        .create_token(u.id, "opds", "lgl01", "tokhash", "[\"read\"]", None)
        .await
        .unwrap();
    assert!(db.get_token_by_prefix("lgl01").await.unwrap().is_some());
    assert!(db.get_token_by_prefix("nope").await.unwrap().is_none());
    db.revoke_token(t.id).await.unwrap();
    assert!(db.get_token_by_prefix("lgl01").await.unwrap().is_none());
    // Password change and disable revoke sessions.
    db.set_password_hash(u.id, "new-hash").await.unwrap();
    assert!(db.get_session("hash1").await.unwrap().is_none());
}

#[tokio::test]
async fn sharing_grant_revoke() {
    let (_d, db) = test_db().await;
    let c = db
        .create_collection("fam", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let u = db.create_user("bob", None, "h", "user").await.unwrap();
    assert!(db.get_access(c.id, u.id).await.unwrap().is_none());
    db.grant_access(c.id, u.id, "read", None).await.unwrap();
    assert_eq!(
        db.get_access(c.id, u.id).await.unwrap().as_deref(),
        Some("read")
    );
    db.grant_access(c.id, u.id, "write", None).await.unwrap();
    assert_eq!(
        db.get_access(c.id, u.id).await.unwrap().as_deref(),
        Some("write")
    );
    let members = db.list_members(c.id).await.unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].username, "bob");
    db.revoke_access(c.id, u.id).await.unwrap();
    assert!(db.get_access(c.id, u.id).await.unwrap().is_none());
    assert!(db.list_members(c.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn outbox_claim_ack() {
    let (_d, db) = test_db().await;
    sqlx::query("INSERT INTO outbox (topic, payload_json) VALUES ('t', '{}'), ('t', '{}')")
        .execute(db.pool())
        .await
        .unwrap();
    let got = db.outbox_claim(10, 60, "w1").await.unwrap();
    assert_eq!(got.len(), 2);
    let more = db.outbox_claim(10, 60, "w2").await.unwrap();
    assert!(more.is_empty());
    for row in &got {
        db.outbox_ack(row.id).await.unwrap();
    }
    let again = db.outbox_claim(10, 60, "w3").await.unwrap();
    assert!(again.is_empty());
}

async fn outbox_ids(db: &Db) -> Vec<i64> {
    sqlx::query_scalar::<_, i64>("SELECT id FROM outbox ORDER BY id")
        .fetch_all(db.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn prune_empty_table_removes_nothing() {
    let (_d, db) = test_db().await;
    assert_eq!(db.prune_outbox(30).await.unwrap(), 0);
    assert_eq!(db.outbox_max_id().await.unwrap(), 0);
}

#[tokio::test]
async fn prune_respects_age_boundary_and_reports_count() {
    let (_d, db) = test_db().await;
    sqlx::query(
        "INSERT INTO outbox (topic, payload_json, created_at) VALUES
           ('old', '{}', datetime('now', '-31 days')),
           ('young', '{}', datetime('now', '-29 days')),
           ('fresh', '{}', datetime('now'))",
    )
    .execute(db.pool())
    .await
    .unwrap();
    assert_eq!(db.prune_outbox(30).await.unwrap(), 1);
    let ids = outbox_ids(&db).await;
    assert_eq!(ids.len(), 2, "old row deleted, young + fresh kept");
    assert_eq!(db.outbox_max_id().await.unwrap(), *ids.last().unwrap());
    // Second prune is a no-op for the now-young boundary row.
    assert_eq!(db.prune_outbox(30).await.unwrap(), 0);
    assert_eq!(outbox_ids(&db).await, ids);
}

#[tokio::test]
async fn prune_keeps_newest_row_even_when_old() {
    let (_d, db) = test_db().await;
    // Single old row: it IS the newest, so it must survive.
    sqlx::query(
        "INSERT INTO outbox (topic, payload_json, created_at)
         VALUES ('solo', '{}', datetime('now', '-60 days'))",
    )
    .execute(db.pool())
    .await
    .unwrap();
    let max_before = db.outbox_max_id().await.unwrap();
    assert_eq!(db.prune_outbox(30).await.unwrap(), 0);
    assert_eq!(db.outbox_max_id().await.unwrap(), max_before);
    // Two old rows: the older is pruned, the newest stays.
    sqlx::query(
        "INSERT INTO outbox (topic, payload_json, created_at)
         VALUES ('older', '{}', datetime('now', '-60 days'))",
    )
    .execute(db.pool())
    .await
    .unwrap();
    // `older` has a larger id than `solo`, so `solo` is now prunable
    // and `older` becomes the newest.
    assert_eq!(db.prune_outbox(30).await.unwrap(), 1);
    let ids = outbox_ids(&db).await;
    assert_eq!(ids, vec![db.outbox_max_id().await.unwrap()]);
}

#[tokio::test]
async fn prune_never_touches_claimed_rows() {
    let (_d, db) = test_db().await;
    sqlx::query(
        "INSERT INTO outbox (topic, payload_json, created_at) VALUES
           ('old-unclaimed', '{}', datetime('now', '-45 days')),
           ('old-claimed', '{}', datetime('now', '-45 days')),
           ('fresh', '{}', datetime('now'))",
    )
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE outbox SET claim = 'relay', claimed_until = datetime('now', '+1 hour')
         WHERE topic = 'old-claimed'",
    )
    .execute(db.pool())
    .await
    .unwrap();
    let ids_before = outbox_ids(&db).await;
    assert_eq!(db.prune_outbox(30).await.unwrap(), 1);
    let ids_after = outbox_ids(&db).await;
    assert_eq!(ids_after.len(), 2);
    assert!(ids_after.contains(&ids_before[1]), "claimed row kept");
    assert!(ids_after.contains(&ids_before[2]), "newest row kept");
    assert!(
        !ids_after.contains(&ids_before[0]),
        "unclaimed old row pruned"
    );
}

#[tokio::test]
async fn job_lifecycle() {
    let (_d, db) = test_db().await;
    let alice = db.create_user("alice", None, "hash", "user").await.unwrap();
    let bob = db.create_user("bob", None, "hash", "user").await.unwrap();
    let j1 = db
        .enqueue_job("scan", "k1", "{}", 0, 3, 0, Some(alice.id))
        .await
        .unwrap();
    assert_eq!(j1.initiator_user_id, Some(alice.id));
    // Idempotent: same key returns the same job, initiator stays
    // with the first enqueuer (never overwritten by a later caller).
    let j1b = db
        .enqueue_job("scan", "k1", "{}", 0, 3, 0, Some(bob.id))
        .await
        .unwrap();
    assert_eq!(j1.id, j1b.id);
    assert_eq!(j1b.initiator_user_id, Some(alice.id));
    assert_eq!(
        db.get_job(j1.id).await.unwrap().initiator_user_id,
        Some(alice.id)
    );
    let c = db.claim_job(&["scan"], 60, "w1").await.unwrap();
    assert!(c.is_some());
    assert!(db.claim_job(&["scan"], 60, "w2").await.unwrap().is_none());
    db.complete_job(j1.id).await.unwrap();
    assert_eq!(db.get_job(j1.id).await.unwrap().state, "done");
    // Retryable failure requeues until the budget is spent.
    let j2 = db
        .enqueue_job("hash", "k2", "{}", 0, 2, 0, None)
        .await
        .unwrap();
    assert_eq!(j2.initiator_user_id, None);
    let _ = db.claim_job(&["hash"], 60, "w1").await.unwrap().unwrap();
    db.fail_job(j2.id, "boom", true, 0).await.unwrap();
    assert_eq!(db.get_job(j2.id).await.unwrap().state, "queued");
    let _ = db.claim_job(&["hash"], 60, "w1").await.unwrap().unwrap();
    db.fail_job(j2.id, "boom", true, 0).await.unwrap();
    assert_eq!(db.get_job(j2.id).await.unwrap().state, "dead");
    // Crashed worker recovery.
    let j3 = db
        .enqueue_job("x", "k3", "{}", 0, 3, 0, None)
        .await
        .unwrap();
    let _ = db.claim_job(&["x"], 60, "w1").await.unwrap().unwrap();
    sqlx::query("UPDATE jobs SET lease_until = '2000-01-01' WHERE id = ?")
        .bind(j3.id)
        .execute(db.pool())
        .await
        .unwrap();
    assert_eq!(db.recover_crashed().await.unwrap(), 1);
    assert_eq!(db.get_job(j3.id).await.unwrap().state, "queued");
    // Initiator-scoped newest-first listing: None = all (incl.
    // NULL), Some(uid) = only that initiator's rows, never NULL.
    let all = db.list_jobs_newest(10, None).await.unwrap();
    assert_eq!(
        all.iter().map(|j| j.id).collect::<Vec<_>>(),
        vec![j3.id, j2.id, j1.id]
    );
    let alice_jobs = db.list_jobs_newest(10, Some(alice.id)).await.unwrap();
    assert_eq!(
        alice_jobs.iter().map(|j| j.id).collect::<Vec<_>>(),
        vec![j1.id]
    );
    assert!(
        db.list_jobs_newest(10, Some(bob.id))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn fts_search_and_reindex() {
    let (_d, db) = test_db().await;
    let c = db
        .create_collection("fam", "/tmp", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let b = db
        .insert_book(
            "Dune Messiah",
            "dune messiah",
            None,
            None,
            None,
            Some("en"),
            Some("desert sequel"),
        )
        .await
        .unwrap();
    let aid = db.ensure_author("Frank Herbert").await.unwrap();
    db.link_author(b.id, aid, 0).await.unwrap();
    db.insert_file(
        b.id,
        c.id,
        "d.epub",
        "d.epub",
        "epub",
        10,
        1,
        "fp",
        Some("h"),
    )
    .await
    .unwrap();
    let hits = db.search_books(&[c.id], "desert", 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].book_id, b.id);
    let hits = db.search_books(&[c.id], "herbert", 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    // No access -> no results, never everything.
    assert!(db.search_books(&[], "desert", 10).await.unwrap().is_empty());
    assert!(
        db.search_books(&[c.id + 999], "desert", 10)
            .await
            .unwrap()
            .is_empty()
    );
    // Syntax-hostile input cannot break the query.
    let hits = db
        .search_books(&[c.id], "desert\" OR \"1\"=\"1", 10)
        .await
        .unwrap();
    assert!(hits.is_empty());
    // Rebuild from relational truth.
    let n = db.reindex_fts().await.unwrap();
    assert_eq!(n, 1);
    let hits = db.search_books(&[c.id], "messiah", 10).await.unwrap();
    assert_eq!(hits.len(), 1);
}
