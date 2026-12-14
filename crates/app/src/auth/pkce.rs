//! PKCE (RFC 7636) verifier/challenge and the OAuth `state` value.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};

/// `n` random bytes from the OS.
fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("OS random number generator unavailable");
    b
}

/// A code verifier: 64 random bytes as base64url = 86 characters from `[A-Za-z0-9_-]`
/// (Spotify allows 43 to 128 characters from `[A-Za-z0-9_.~-]`).
pub fn new_verifier() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes::<64>())
}

/// `BASE64URL(SHA256(verifier))`, no padding.
pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// An unguessable one-time `state` (or CSRF token): 24 random bytes, 32 characters.
pub fn new_state() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes::<24>())
}

/// Constant-time comparison for secrets such as `state` and the CSRF token.
pub fn secrets_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7636_appendix_b_vector() {
        // The example from RFC 7636 appendix B.
        let v = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(challenge(v), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn verifier_shape() {
        let v = new_verifier();
        assert!((43..=128).contains(&v.len()), "{}", v.len());
        assert!(v
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        assert_ne!(v, new_verifier());
        let c = challenge(&v);
        assert_eq!(c.len(), 43);
        assert!(!c.contains('='));
    }

    #[test]
    fn state_is_random_and_compares() {
        let (a, b) = (new_state(), new_state());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(secrets_equal(&a, &a.clone()));
        assert!(!secrets_equal(&a, &b));
        assert!(!secrets_equal(&a, &a[..31]));
        assert!(!secrets_equal("", "x"));
    }
}
