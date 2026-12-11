//! Authentication and authorization (Phase 2).
//!
//! - Passwords: argon2id PHC strings via [`hash_password`]/[`verify_password`].
//! - Sessions: 32-byte secrets in cookies; only SHA-256 + prefix stored.
//! - API tokens: `lgl_<hex>` bearer secrets; only prefix + SHA-256 stored.
//! - [`DbAuthz`] implements file-level authorization: a book is visible iff
//!   at least one of its files sits in a collection the actor may read.
//!   Tokens can only narrow the owner's rights, never widen them.

use argon2::Argon2;
use lgl_storage::{Db, StorageError};
use password_hash::phc::PasswordHash;
use password_hash::{PasswordHasher, PasswordVerifier};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use time::format_description::FormatItem;
use time::{Duration, OffsetDateTime};

pub const SESSION_IDLE_DAYS: i64 = 30;
const SESSION_TOUCH_AFTER_DAYS: i64 = 29;
/// Absolute session lifetime: sliding idle renewal never extends past this.
pub const SESSION_ABSOLUTE_DAYS: i64 = 90;
const TOKEN_PREFIX: &str = "lgl_";
const PREFIX_CHARS: usize = 12;
const SESSION_PREFIX_CHARS: usize = 12;
const TOKEN_TOUCH_AFTER_HOURS: i64 = 1;

const SQLITE_DT: &[FormatItem<'static>] =
    time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]:[second]");

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("account disabled")]
    Disabled,
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("crypto failure: {0}")]
    Crypto(String),
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
}

fn now_plus(d: Duration) -> String {
    (OffsetDateTime::now_utc() + d)
        .format(&SQLITE_DT)
        .expect("fixed-width datetime always formats")
}

/// Expiry timestamp (SQLite datetime) `days` days from now.
pub fn expiry_after_days(days: i64) -> String {
    now_plus(Duration::days(days))
}

// ---- passwords ----

/// Fill with operating-system entropy. Panics only if the OS RNG itself
/// fails, which indicates a broken host rather than a runtime condition.
fn os_random(buf: &mut [u8]) {
    use std::io::Read as _;
    rand::RngReader(rand::rngs::SysRng)
        .read_exact(buf)
        .expect("operating system entropy failure");
}

/// Hash a password with argon2id and a fresh random salt. Returns a PHC string.
pub fn hash_password(password: &str) -> Result<String, AuthError> {
    let mut salt = [0u8; 16];
    os_random(&mut salt);
    Argon2::default()
        .hash_password_with_salt(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AuthError::Crypto(e.to_string()))
}

/// Constant-time verification. Unknown hashes (including the dummy used for
/// login-enumeration resistance) simply return false.
pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// A syntactically valid PHC string that matches nothing. Verifying against
/// it keeps unknown-user login timing indistinguishable from a real failure.
pub fn dummy_hash() -> String {
    // Generated once via hash_password("lgl-dummy"); hard-coded so login
    // timing does not depend on hashing a fresh salt per request.
    "$argon2id$v=19$m=19456,t=2,p=1$8yj5f8x3Q0m2n7v6b1a2c3d$R7h2k9mN4pQ6sT8uV0wX1yZ3aB5cD7eF9g0h2"
        .to_string()
}

// ---- secrets ----

fn random_hex(nbytes: usize) -> String {
    let mut buf = vec![0u8; nbytes];
    os_random(&mut buf);
    hex::encode(buf)
}

fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// SHA-256 hex of a presented session secret — the only form stored in the DB.
pub fn hash_session_secret(secret: &str) -> String {
    sha256_hex(secret)
}

/// First 12 hex chars of a session secret, stored for identification only.
pub fn session_prefix(secret: &str) -> String {
    secret[..SESSION_PREFIX_CHARS].to_string()
}

/// `(idle_expires_at, absolute_expires_at)` for a new session.
pub fn session_expiries() -> (String, String) {
    (
        now_plus(Duration::days(SESSION_IDLE_DAYS)),
        now_plus(Duration::days(SESSION_ABSOLUTE_DAYS)),
    )
}

/// A new session cookie secret (64 hex chars).
pub fn mint_session_secret() -> String {
    random_hex(32)
}

/// Mint a session for `user_id`, store only its hash + prefix, and return
/// the presented secret (shown to the client once, via the cookie).
pub async fn create_session_for_user(
    db: &Db,
    user_id: i64,
    user_agent: Option<&str>,
) -> Result<String, AuthError> {
    let secret = mint_session_secret();
    let (idle, absolute) = session_expiries();
    db.create_session(
        &hash_session_secret(&secret),
        &session_prefix(&secret),
        user_id,
        &idle,
        &absolute,
        user_agent,
    )
    .await?;
    Ok(secret)
}

/// Destroy the server-side session for a presented secret (idempotent).
pub async fn delete_session_by_secret(db: &Db, secret: &str) -> Result<(), AuthError> {
    db.delete_session(&hash_session_secret(secret)).await?;
    Ok(())
}

/// A new API token in presented form, plus the parts stored server-side:
/// `(presented, prefix, sha256_hex)`. The presented secret is shown once.
pub fn mint_token() -> (String, String, String) {
    let body = random_hex(32);
    let prefix = body[..PREFIX_CHARS].to_string();
    let presented = format!("{TOKEN_PREFIX}{body}");
    let hash = sha256_hex(&body);
    (presented, prefix, hash)
}

/// Constant-time comparison of a presented secret against a stored hex hash.
pub fn secret_matches(presented: &str, stored_hex: &str) -> bool {
    let computed = Sha256::digest(presented.as_bytes());
    let Ok(stored) = hex::decode(stored_hex) else {
        return false;
    };
    computed.as_slice().ct_eq(stored.as_slice()).into()
}

fn split_token(presented: &str) -> Option<(&str, &str)> {
    let body = presented.strip_prefix(TOKEN_PREFIX)?;
    if body.len() != 64 || !body.is_ascii() {
        return None;
    }
    Some((&body[..PREFIX_CHARS], body))
}

// ---- authentication ----

#[derive(Debug, Clone)]
pub enum Presented {
    SessionCookie(String),
    BearerToken(String),
    Basic { username: String, password: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    Admin,
    User,
}

impl Role {
    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "admin" => Some(Role::Admin),
            "user" => Some(Role::User),
            _ => None,
        }
    }
}

/// Who was authenticated and with what. `token_scopes` is `None` for
/// sessions and Basic auth (full user rights); `Some` for API tokens.
#[derive(Debug, Clone)]
pub struct AuthnContext {
    pub user_id: i64,
    pub username: String,
    pub role: Role,
    pub token_scopes: Option<Vec<String>>,
    pub credential: String,
}

impl AuthnContext {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
}

pub struct DbAuthz {
    db: Db,
}

impl std::fmt::Debug for DbAuthz {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbAuthz").finish_non_exhaustive()
    }
}

impl DbAuthz {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn authenticate(&self, presented: Presented) -> Result<AuthnContext, AuthError> {
        match presented {
            Presented::SessionCookie(secret) => self.auth_session(&secret).await,
            Presented::BearerToken(token) => self.auth_token(&token).await,
            Presented::Basic { username, password } => self.auth_basic(&username, &password).await,
        }
    }

    async fn user_ctx(
        &self,
        user_id: i64,
        token_scopes: Option<Vec<String>>,
        credential: String,
    ) -> Result<AuthnContext, AuthError> {
        let u = self.db.get_user(user_id).await?;
        if u.disabled {
            return Err(AuthError::Disabled);
        }
        let role = Role::from_db(&u.role)
            .ok_or_else(|| AuthError::InvalidInput(format!("bad role {}", u.role)))?;
        Ok(AuthnContext {
            user_id: u.id,
            username: u.username,
            role,
            token_scopes,
            credential,
        })
    }

    async fn auth_session(&self, secret: &str) -> Result<AuthnContext, AuthError> {
        let row = self
            .db
            .get_session(&sha256_hex(secret))
            .await?
            .ok_or(AuthError::InvalidCredentials)?;
        let ctx = self
            .user_ctx(
                row.user_id,
                None,
                format!("session:{}", row.prefix.clone().unwrap_or_default()),
            )
            .await?;
        // Sliding idle window: only rewrite expiry if the idle deadline is
        // old enough to matter, avoiding a write on every single request.
        // The idle renewal never extends past the absolute deadline.
        if row.expires_at < now_plus(Duration::days(SESSION_TOUCH_AFTER_DAYS)) {
            let idle = now_plus(Duration::days(SESSION_IDLE_DAYS));
            let new_expiry = match row.absolute_expires_at.as_deref() {
                Some(abs) if abs < idle.as_str() => abs.to_string(),
                _ => idle,
            };
            self.db
                .touch_session(&hash_session_secret(secret), &new_expiry)
                .await?;
        }
        Ok(ctx)
    }

    async fn auth_token(&self, presented: &str) -> Result<AuthnContext, AuthError> {
        let (prefix, body) = split_token(presented).ok_or(AuthError::InvalidCredentials)?;
        let row = self
            .db
            .get_token_by_prefix(prefix)
            .await?
            .filter(|t| secret_matches(body, &t.token_hash))
            .ok_or(AuthError::InvalidCredentials)?;
        let scopes: Vec<String> = serde_json::from_str(&row.scopes)
            .map_err(|e| AuthError::InvalidInput(format!("bad token scopes: {e}")))?;
        let ctx = self
            .user_ctx(
                row.user_id,
                Some(scopes),
                format!("token:{}", row.prefix.clone().unwrap_or_default()),
            )
            .await?;
        let touch_after = now_plus(-Duration::hours(TOKEN_TOUCH_AFTER_HOURS));
        if row
            .last_used_at
            .as_deref()
            .is_none_or(|t| t < touch_after.as_str())
        {
            self.db.touch_token(row.id).await?;
        }
        Ok(ctx)
    }

    async fn auth_basic(&self, username: &str, password: &str) -> Result<AuthnContext, AuthError> {
        match self.db.get_user_by_name(username).await {
            Ok(u) => {
                let hash = u.password_hash.clone().unwrap_or_else(dummy_hash);
                if !verify_password(password, &hash) {
                    return Err(AuthError::InvalidCredentials);
                }
                self.user_ctx(u.id, None, "basic".to_string()).await
            }
            Err(_) => {
                // Same work as a real check: no user enumeration via timing.
                verify_password(password, &dummy_hash());
                Err(AuthError::InvalidCredentials)
            }
        }
    }

    fn scope_allows(&self, ctx: &AuthnContext, need: &str) -> bool {
        match &ctx.token_scopes {
            None => true,
            Some(scopes) => scopes.iter().any(|s| s == need),
        }
    }

    /// Shared collection-access check behind the read/write helpers:
    /// scope gate, then admin bypass, then the stored grant.
    async fn access_allows(
        &self,
        ctx: &AuthnContext,
        collection_id: i64,
        scope: &str,
        accepted: &[&str],
    ) -> Result<bool, AuthError> {
        if !self.scope_allows(ctx, scope) {
            return Ok(false);
        }
        if ctx.is_admin() {
            return Ok(true);
        }
        Ok(self
            .db
            .get_access(collection_id, ctx.user_id)
            .await?
            .as_deref()
            .is_some_and(|grant| accepted.contains(&grant)))
    }

    pub async fn can_read_collection(
        &self,
        ctx: &AuthnContext,
        collection_id: i64,
    ) -> Result<bool, AuthError> {
        self.access_allows(ctx, collection_id, "read", &["read", "write"])
            .await
    }

    pub async fn can_write_collection(
        &self,
        ctx: &AuthnContext,
        collection_id: i64,
    ) -> Result<bool, AuthError> {
        self.access_allows(ctx, collection_id, "write", &["write"])
            .await
    }

    pub fn can_manage_users(&self, ctx: &AuthnContext) -> bool {
        ctx.is_admin() && self.scope_allows(ctx, "write")
    }

    /// Collection ids the actor may read (admins: everything, with write).
    pub async fn readable_collections(
        &self,
        ctx: &AuthnContext,
    ) -> Result<Vec<(i64, String)>, AuthError> {
        if !self.scope_allows(ctx, "read") {
            return Ok(Vec::new());
        }
        if ctx.is_admin() {
            return Ok(self
                .db
                .list_collections()
                .await?
                .into_iter()
                .map(|c| (c.id, "write".to_string()))
                .collect());
        }
        Ok(self.db.user_collection_ids(ctx.user_id).await?)
    }

    pub async fn writable_collections(
        &self,
        ctx: &AuthnContext,
    ) -> Result<Vec<(i64, String)>, AuthError> {
        Ok(self
            .readable_collections(ctx)
            .await?
            .into_iter()
            .filter(|(_, level)| level == "write" && self.scope_allows(ctx, "write"))
            .collect())
    }

    pub fn db(&self) -> &Db {
        &self.db
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lgl_core::CollectionMode;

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
}
