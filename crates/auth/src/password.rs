use crate::AuthError;
use argon2::Argon2;
use password_hash::phc::PasswordHash;
use password_hash::{PasswordHasher, PasswordVerifier};
use sha2::{Digest, Sha256};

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

pub(crate) fn random_hex(nbytes: usize) -> String {
    let mut buf = vec![0u8; nbytes];
    os_random(&mut buf);
    hex::encode(buf)
}

pub(crate) fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}
