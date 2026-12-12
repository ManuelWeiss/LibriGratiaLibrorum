use crate::password::{random_hex, sha256_hex};
use crate::{PREFIX_CHARS, TOKEN_PREFIX};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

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

pub(crate) fn split_token(presented: &str) -> Option<(&str, &str)> {
    let body = presented.strip_prefix(TOKEN_PREFIX)?;
    if body.len() != 64 || !body.is_ascii() {
        return None;
    }
    Some((&body[..PREFIX_CHARS], body))
}
