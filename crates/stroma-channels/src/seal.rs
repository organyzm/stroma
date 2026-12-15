// SPDX-License-Identifier: AGPL-3.0-or-later
//! The vault of the delegated sessions: a person's Matrix session (access and refresh tokens) is sealed
//! in Postgres (ChaCha20-Poly1305, bound to its row), never readable back by any route, never journaled,
//! never in a Matrix message nor a log.

use std::fmt;

use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

/// A person's Matrix session held by the connector (device "<Channel> (connector)").
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    pub device_id: String,
    /// When the access token expires (0: unknown).
    #[serde(default)]
    pub expires_at_ms: i64,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("device_id", &self.device_id)
            .field("access_token", &"***")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "***"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("vault: {0}")]
pub struct SealError(pub String);

/// Seals and opens sessions with one key (32 bytes, 64 hex characters).
pub struct Sealer {
    key: LessSafeKey,
}

impl fmt::Debug for Sealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sealer(***)")
    }
}

impl Sealer {
    pub fn from_hex(hex_key: &str) -> Result<Self, SealError> {
        let bytes = hex::decode(hex_key.trim())
            .map_err(|_| SealError("the key is not hexadecimal".into()))?;
        if bytes.len() != 32 {
            return Err(SealError("the key has 64 hexadecimal characters".into()));
        }
        let unbound =
            UnboundKey::new(&CHACHA20_POLY1305, &bytes).map_err(|_| SealError("bad key".into()))?;
        Ok(Self {
            key: LessSafeKey::new(unbound),
        })
    }

    /// A key of its own for a part (`channels`), from a shared one: the shared key never seals two
    /// kinds of things.
    pub fn derived(hex_key: &str, part: &str) -> Result<Self, SealError> {
        let bytes = hex::decode(hex_key.trim())
            .map_err(|_| SealError("the key is not hexadecimal".into()))?;
        let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &bytes);
        let tag = ring::hmac::sign(&k, format!("stroma {part} vault").as_bytes());
        Self::from_hex(&hex::encode(tag.as_ref()))
    }

    /// Nonce followed by the sealed bytes; `row` binds them to where they are kept.
    pub fn seal(&self, session: &Session, row: &str) -> Result<Vec<u8>, SealError> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| SealError("no randomness".into()))?;
        let mut data = serde_json::to_vec(session).map_err(|e| SealError(e.to_string()))?;
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(row.as_bytes()),
                &mut data,
            )
            .map_err(|_| SealError("cannot seal".into()))?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&data);
        Ok(out)
    }

    pub fn open(&self, sealed: &[u8], row: &str) -> Result<Session, SealError> {
        if sealed.len() < NONCE_LEN + 16 {
            return Err(SealError("too short".into()));
        }
        let (n, rest) = sealed.split_at(NONCE_LEN);
        let nonce =
            Nonce::try_assume_unique_for_key(n).map_err(|_| SealError("bad nonce".into()))?;
        let mut data = rest.to_vec();
        let plain = self
            .key
            .open_in_place(nonce, Aad::from(row.as_bytes()), &mut data)
            .map_err(|_| SealError("cannot open (another key, or another row)".into()))?;
        serde_json::from_slice(plain).map_err(|e| SealError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> Session {
        Session {
            access_token: "mat_secret".into(),
            refresh_token: Some("mar_secret".into()),
            device_id: "DEV".into(),
            expires_at_ms: 5,
        }
    }

    #[test]
    fn a_session_opens_only_on_its_row_and_never_shows() {
        let k = Sealer::from_hex(&"ab".repeat(32)).unwrap();
        let sealed = k.seal(&s(), "discord:42").unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("secret"));
        assert_eq!(k.open(&sealed, "discord:42").unwrap(), s());
        assert!(k.open(&sealed, "discord:43").is_err());
        let other = Sealer::derived(&"ab".repeat(32), "channels").unwrap();
        assert!(other.open(&sealed, "discord:42").is_err());
        assert!(!format!("{:?}", s()).contains("secret"));
        assert!(Sealer::from_hex("abcd").is_err());
    }
}
