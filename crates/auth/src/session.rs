use crate::password::{random_hex, sha256_hex};
use crate::{AuthError, SESSION_ABSOLUTE_DAYS, SESSION_IDLE_DAYS, SESSION_PREFIX_CHARS, now_plus};
use lgl_storage::Db;
use time::Duration;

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
