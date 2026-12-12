//! Authentication and authorization (Phase 2).
//!
//! - Passwords: argon2id PHC strings via [`hash_password`]/[`verify_password`].
//! - Sessions: 32-byte secrets in cookies; only SHA-256 + prefix stored.
//! - API tokens: `lgl_<hex>` bearer secrets; only prefix + SHA-256 stored.
//! - [`DbAuthz`] implements file-level authorization: a book is visible iff
//!   at least one of its files sits in a collection the actor may read.
//!   Tokens can only narrow the owner's rights, never widen them.

use lgl_storage::StorageError;
use time::format_description::FormatItem;
use time::{Duration, OffsetDateTime};

pub const SESSION_IDLE_DAYS: i64 = 30;
pub(crate) const SESSION_TOUCH_AFTER_DAYS: i64 = 29;
/// Absolute session lifetime: sliding idle renewal never extends past this.
pub const SESSION_ABSOLUTE_DAYS: i64 = 90;
pub(crate) const TOKEN_PREFIX: &str = "lgl_";
pub(crate) const PREFIX_CHARS: usize = 12;
pub(crate) const SESSION_PREFIX_CHARS: usize = 12;
pub(crate) const TOKEN_TOUCH_AFTER_HOURS: i64 = 1;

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

pub(crate) fn now_plus(d: Duration) -> String {
    (OffsetDateTime::now_utc() + d)
        .format(&SQLITE_DT)
        .expect("fixed-width datetime always formats")
}

/// Expiry timestamp (SQLite datetime) `days` days from now.
pub fn expiry_after_days(days: i64) -> String {
    now_plus(Duration::days(days))
}

mod authz;
mod password;
mod session;
mod token;
mod types;

pub use authz::DbAuthz;
pub use password::{dummy_hash, hash_password, verify_password};
pub use session::{
    create_session_for_user, delete_session_by_secret, hash_session_secret, mint_session_secret,
    session_expiries, session_prefix,
};
pub use token::{mint_token, secret_matches};
pub use types::{AuthnContext, Presented, Role};

#[cfg(test)]
mod auth_tests;
