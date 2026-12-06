//! Encryption of `dispute.contact_enc` (XChaCha20-Poly1305).
//!
//! The public router encrypts the optional contact address of a dispute
//! before the insert; the admin router decrypts it only on the audited
//! "reveal contact" action. Both sides use this module so that the format
//! lives in one place:
//!
//! ```text
//! blob = 0x01 || nonce (24 bytes) || ciphertext-and-tag
//! key  = SHA-256("bb-contact-v1" || 0x00 || secrets.contact_enc_key)
//! ```
//!
//! The key derivation accepts a secret of any length or encoding. Rotating
//! the secret needs a re-encryption of the stored rows (runbooks, 08).

use bb_core::config::Secret;
use bb_core::{Error, Result};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use sha2::{Digest, Sha256};

use crate::entropy::random_bytes;

const VERSION: u8 = 1;
const NONCE_LEN: usize = 24;

/// The data key for dispute contact addresses.
#[derive(Clone)]
pub struct ContactKey([u8; 32]);

impl std::fmt::Debug for ContactKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ContactKey(***)")
    }
}

impl ContactKey {
    /// Derives the key from `secrets.contact_enc_key`.
    #[must_use]
    pub fn from_secret(secret: &Secret) -> Self {
        Self::from_bytes(secret.expose().as_bytes())
    }

    /// Derives the key from raw secret bytes.
    #[must_use]
    pub fn from_bytes(secret: &[u8]) -> Self {
        let mut h = Sha256::new();
        h.update(b"bb-contact-v1");
        h.update([0u8]);
        h.update(secret);
        let digest = h.finalize();
        let mut key = [0u8; 32];
        key.copy_from_slice(digest.as_slice());
        Self(key)
    }

    /// Encrypts a contact address for `dispute.contact_enc`.
    pub fn encrypt(&self, plaintext: &str) -> Result<Vec<u8>> {
        let nonce: [u8; NONCE_LEN] = random_bytes();
        let cipher = XChaCha20Poly1305::new(Key::from_slice(&self.0));
        let ciphertext = cipher
            .encrypt(XNonce::from_slice(&nonce), plaintext.as_bytes())
            .map_err(|_| Error::internal("contact encryption failed"))?;
        let mut out = Vec::with_capacity(1 + NONCE_LEN + ciphertext.len());
        out.push(VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Decrypts a `dispute.contact_enc` value. Used by the admin router's
    /// "reveal contact" action.
    #[allow(dead_code)]
    pub fn decrypt(&self, blob: &[u8]) -> Result<String> {
        let Some((version, rest)) = blob.split_first() else {
            return Err(Error::invalid("contact blob is empty"));
        };
        if *version != VERSION || rest.len() <= NONCE_LEN {
            return Err(Error::invalid("contact blob has an unknown format"));
        }
        let (nonce, ciphertext) = rest.split_at(NONCE_LEN);
        let cipher = XChaCha20Poly1305::new(Key::from_slice(&self.0));
        let plain = cipher
            .decrypt(XNonce::from_slice(nonce), ciphertext)
            .map_err(|_| {
                Error::invalid("contact blob could not be decrypted (wrong key or corrupt data)")
            })?;
        String::from_utf8(plain).map_err(|_| Error::invalid("contact blob is not UTF-8"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let key = ContactKey::from_bytes(b"dev-secret");
        let blob = key.encrypt("name@example.org").unwrap();
        assert_eq!(blob[0], VERSION);
        assert!(!blob.windows(4).any(|w| w == b"name"));
        assert_eq!(key.decrypt(&blob).unwrap(), "name@example.org");
    }

    #[test]
    fn wrong_key_and_tampering_fail() {
        let key = ContactKey::from_bytes(b"a");
        let mut blob = key.encrypt("x@example.org").unwrap();
        assert!(ContactKey::from_bytes(b"b").decrypt(&blob).is_err());
        let last = blob.len() - 1;
        blob[last] ^= 1;
        assert!(key.decrypt(&blob).is_err());
        assert!(key.decrypt(&[]).is_err());
        assert!(key.decrypt(&[9, 1, 2]).is_err());
    }

    #[test]
    fn nonces_are_fresh() {
        let key = ContactKey::from_bytes(b"a");
        assert_ne!(key.encrypt("same").unwrap(), key.encrypt("same").unwrap());
    }
}
