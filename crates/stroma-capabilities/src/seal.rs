// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sealed secrets: accounts of capabilities are stored encrypted
//! (ChaCha20-Poly1305, a 32-byte key from the daemon's configuration), each
//! bound to its row (scope, owner, capability, instance) so that a sealed value
//! copied to another row does not open. Stroma opens one only to send it to the
//! capability at call time; no route reads it back.

use std::fmt;

use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SealError {
    #[error("the secrets key must be 64 hexadecimal characters (32 bytes)")]
    BadKey,
    #[error("cannot seal")]
    Seal,
    #[error("cannot open a sealed secret (another key, or another row)")]
    Open,
}

pub struct Sealer {
    key: LessSafeKey,
    rng: SystemRandom,
}

impl fmt::Debug for Sealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sealer(***)")
    }
}

impl Sealer {
    /// From 64 hexadecimal characters.
    pub fn from_hex(key: &str) -> Result<Self, SealError> {
        let bytes = hex::decode(key.trim()).map_err(|_| SealError::BadKey)?;
        if bytes.len() != 32 {
            return Err(SealError::BadKey);
        }
        let key = UnboundKey::new(&CHACHA20_POLY1305, &bytes).map_err(|_| SealError::BadKey)?;
        Ok(Self {
            key: LessSafeKey::new(key),
            rng: SystemRandom::new(),
        })
    }

    /// nonce ‖ ciphertext ‖ tag.
    pub fn seal(&self, aad: &str, plain: &[u8]) -> Result<Vec<u8>, SealError> {
        let mut nonce = [0u8; NONCE_LEN];
        self.rng.fill(&mut nonce).map_err(|_| SealError::Seal)?;
        let mut buf = plain.to_vec();
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad.as_bytes()),
                &mut buf,
            )
            .map_err(|_| SealError::Seal)?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&buf);
        Ok(out)
    }

    pub fn open(&self, aad: &str, sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        if sealed.len() < NONCE_LEN {
            return Err(SealError::Open);
        }
        let (n, rest) = sealed.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(n).map_err(|_| SealError::Open)?;
        let mut buf = rest.to_vec();
        let plain = self
            .key
            .open_in_place(nonce, Aad::from(aad.as_bytes()), &mut buf)
            .map_err(|_| SealError::Open)?;
        Ok(plain.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    #[test]
    fn sealed_values_open_only_on_their_row() {
        let s = Sealer::from_hex(KEY).unwrap();
        let a = s
            .seal("space\nk3x9a2\nmail\ndefault", b"smtp://u:p@h")
            .unwrap();
        let b = s
            .seal("space\nk3x9a2\nmail\ndefault", b"smtp://u:p@h")
            .unwrap();
        assert_ne!(a, b, "a fresh nonce each time");
        assert!(
            !a.windows(4).any(|w| w == b"smtp"),
            "the value is not in clear"
        );
        assert_eq!(
            s.open("space\nk3x9a2\nmail\ndefault", &a).unwrap(),
            b"smtp://u:p@h"
        );
        assert_eq!(
            s.open("space\nzzzzzz\nmail\ndefault", &a),
            Err(SealError::Open)
        );
        let other = Sealer::from_hex(&KEY.replace("00", "ff")).unwrap();
        assert_eq!(
            other.open("space\nk3x9a2\nmail\ndefault", &a),
            Err(SealError::Open)
        );
        assert_eq!(Sealer::from_hex("abcd").err(), Some(SealError::BadKey));
        assert_eq!(format!("{s:?}"), "Sealer(***)");
    }
}
