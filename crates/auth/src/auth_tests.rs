use super::*;
use crate::token::split_token;
use lgl_core::CollectionMode;
use lgl_storage::Db;

async fn test_authz() -> (tempfile::TempDir, DbAuthz, i64, i64) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("t.db")).await.unwrap();
    let admin = db
        .create_user("admin", None, &hash_password("secret").unwrap(), "admin")
        .await
        .unwrap();
    let user = db
        .create_user("bob", None, &hash_password("pw").unwrap(), "user")
        .await
        .unwrap();
    (dir, DbAuthz::new(db), admin.id, user.id)
}

#[test]
fn password_roundtrip_and_dummy() {
    let h = hash_password("correct horse").unwrap();
    assert!(h.starts_with("$argon2id$"));
    assert!(verify_password("correct horse", &h));
    assert!(!verify_password("wrong", &h));
    assert!(!verify_password("anything", "not-a-hash"));
    assert!(!verify_password("anything", &dummy_hash()));
}

#[test]
fn token_mint_format() {
    let (presented, prefix, hash) = mint_token();
    assert!(presented.starts_with("lgl_"));
    assert_eq!(prefix.len(), PREFIX_CHARS);
    assert!(secret_matches(&presented["lgl_".len()..], &hash));
    assert!(!secret_matches("tampered", &hash));
    assert!(split_token(&presented).is_some());
    assert!(split_token("bearer xyz").is_none());
}

#[test]
fn session_expiries_absolute_after_idle() {
    let (idle, absolute) = session_expiries();
    assert!(absolute > idle, "absolute {absolute} > idle {idle}");
    assert_eq!(SESSION_ABSOLUTE_DAYS, 90);
    assert_eq!(SESSION_IDLE_DAYS, 30);
}

#[tokio::test]
async fn session_stores_hash_not_secret_and_absolute_enforced() {
    let (_d, authz, _admin, user) = test_authz().await;
    let secret = create_session_for_user(authz.db(), user, None)
        .await
        .unwrap();
    assert_eq!(secret.len(), 64);
    let row = authz
        .db()
        .get_session(&hash_session_secret(&secret))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(row.id, secret, "only the hash is stored");
    assert_eq!(row.id, hash_session_secret(&secret));
    assert_eq!(
        row.prefix.as_deref(),
        Some(session_prefix(&secret).as_str())
    );
    assert!(row.absolute_expires_at.is_some());
    assert!(row.absolute_expires_at.unwrap() > row.expires_at);
    // Expired absolute deadline rejects even with a far-future idle deadline.
    let expired = mint_session_secret();
    authz
        .db()
        .create_session(
            &hash_session_secret(&expired),
            &session_prefix(&expired),
            user,
            "2099-01-01",
            "2000-01-01",
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        authz.authenticate(Presented::SessionCookie(expired)).await,
        Err(AuthError::InvalidCredentials)
    ));
}

#[tokio::test]
async fn basic_and_session_flow() {
    let (_d, authz, _admin, user) = test_authz().await;
    let ctx = authz
        .authenticate(Presented::Basic {
            username: "bob".to_string(),
            password: "pw".to_string(),
        })
        .await
        .unwrap();
    assert_eq!(ctx.user_id, user);
    assert!(matches!(
        authz
            .authenticate(Presented::Basic {
                username: "bob".to_string(),
                password: "nope".to_string(),
            })
            .await,
        Err(AuthError::InvalidCredentials)
    ));
    assert!(matches!(
        authz
            .authenticate(Presented::Basic {
                username: "ghost".to_string(),
                password: "pw".to_string(),
            })
            .await,
        Err(AuthError::InvalidCredentials)
    ));
    // Sessions: cookie secret authenticates, hash is what's stored.
    let secret = create_session_for_user(authz.db(), user, None)
        .await
        .unwrap();
    let sctx = authz
        .authenticate(Presented::SessionCookie(secret.clone()))
        .await
        .unwrap();
    assert_eq!(sctx.user_id, user);
    assert!(matches!(
        authz
            .authenticate(Presented::SessionCookie("00".repeat(32)))
            .await,
        Err(AuthError::InvalidCredentials)
    ));
}

#[tokio::test]
async fn disabled_user_locked_out_everywhere() {
    let (_d, authz, _admin, user) = test_authz().await;
    let secret = create_session_for_user(authz.db(), user, None)
        .await
        .unwrap();
    authz.db().disable_user(user, true).await.unwrap();
    assert!(matches!(
        authz.authenticate(Presented::SessionCookie(secret)).await,
        Err(AuthError::InvalidCredentials) | Err(AuthError::Disabled)
    ));
    assert!(matches!(
        authz
            .authenticate(Presented::Basic {
                username: "bob".to_string(),
                password: "pw".to_string(),
            })
            .await,
        Err(AuthError::Disabled)
    ));
}

#[tokio::test]
async fn token_scopes_narrow_but_never_widen() {
    let (_d, authz, admin_id, user_id) = test_authz().await;
    let c = authz
        .db()
        .create_collection("fam", "/fam", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    authz
        .db()
        .grant_access(c.id, user_id, "read", None)
        .await
        .unwrap();
    let user_ctx = AuthnContext {
        user_id,
        username: "bob".to_string(),
        role: Role::User,
        token_scopes: None,
        credential: "basic".to_string(),
    };
    assert!(authz.can_read_collection(&user_ctx, c.id).await.unwrap());
    assert!(!authz.can_write_collection(&user_ctx, c.id).await.unwrap());
    // Write-scoped token on a read-only grant: still no write.
    let narrow = AuthnContext {
        token_scopes: Some(vec!["write".to_string()]),
        ..user_ctx.clone()
    };
    assert!(!authz.can_read_collection(&narrow, c.id).await.unwrap());
    assert!(!authz.can_write_collection(&narrow, c.id).await.unwrap());
    // Read token keeps read.
    let read_tok = AuthnContext {
        token_scopes: Some(vec!["read".to_string()]),
        ..user_ctx.clone()
    };
    assert!(authz.can_read_collection(&read_tok, c.id).await.unwrap());
    assert!(!authz.can_write_collection(&read_tok, c.id).await.unwrap());
    // Admin sees everything; admin write token still writes.
    let admin_ctx = AuthnContext {
        user_id: admin_id,
        username: "admin".to_string(),
        role: Role::Admin,
        token_scopes: Some(vec!["read".to_string(), "write".to_string()]),
        credential: "token:x".to_string(),
    };
    assert!(authz.can_read_collection(&admin_ctx, c.id).await.unwrap());
    assert!(authz.can_write_collection(&admin_ctx, c.id).await.unwrap());
    assert!(authz.can_manage_users(&admin_ctx));
    assert!(!authz.can_manage_users(&user_ctx));
    // Full token authentication roundtrip with scope enforcement.
    let (presented, prefix, hash) = mint_token();
    authz
        .db()
        .create_token(user_id, "opds", &prefix, &hash, r#"["read"]"#, None)
        .await
        .unwrap();
    let tctx = authz
        .authenticate(Presented::BearerToken(presented))
        .await
        .unwrap();
    assert_eq!(tctx.token_scopes, Some(vec!["read".to_string()]));
    assert!(authz.can_read_collection(&tctx, c.id).await.unwrap());
    assert!(!authz.can_write_collection(&tctx, c.id).await.unwrap());
    // readable_collections never leaks the unshared collection.
    let c2 = authz
        .db()
        .create_collection("priv", "/priv", CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    let ids: Vec<i64> = authz
        .readable_collections(&tctx)
        .await
        .unwrap()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert!(ids.contains(&c.id));
    assert!(!ids.contains(&c2.id));
}
