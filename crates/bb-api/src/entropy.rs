//! Cryptographically secure random bytes (challenge salts, dispute
//! references, encryption nonces, per-process fallback keys).

// UNVERIFIED: `chacha20poly1305::aead::OsRng` and
// `chacha20poly1305::aead::rand_core::RngCore` are the re-exports of
// `aead` 0.5 that the crate's default `getrandom` feature turns on. If the
// path differs, this is the only place to change.
use chacha20poly1305::aead::rand_core::RngCore;
use chacha20poly1305::aead::OsRng;

/// `N` bytes from the operating system's generator.
#[must_use]
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    OsRng.fill_bytes(&mut buf);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_draws_differ() {
        let a: [u8; 16] = random_bytes();
        let b: [u8; 16] = random_bytes();
        assert_ne!(a, b);
    }
}
