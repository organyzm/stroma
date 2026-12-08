// SPDX-License-Identifier: AGPL-3.0-or-later
//! Signature of Stroma's HTTP calls to a capability (and of webhooks).
//!
//! Header `Stroma-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256>` over
//! `"<t>." + body`, with the secret shared with that capability (one per
//! capability, from the daemon's configuration). A capability checks it in a few
//! lines in any language, refuses a signature older than [`TOLERANCE_SECS`], and
//! uses `Stroma-Call-Id` (also `Idempotency-Key`) to never run a call twice.

use std::fmt;

use ring::hmac;

pub const SIGNATURE_HEADER: &str = "stroma-signature";
pub const CALL_ID_HEADER: &str = "stroma-call-id";
pub const IDEMPOTENCY_HEADER: &str = "idempotency-key";
/// A signature older (or later) than this is refused.
pub const TOLERANCE_SECS: i64 = 300;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    #[error("no signature")]
    Missing,
    #[error("malformed signature header")]
    Malformed,
    #[error("signature too old or in the future")]
    Stale,
    #[error("signature does not match")]
    Mismatch,
}

/// Signs and checks with one capability's shared secret.
#[derive(Clone)]
pub struct Signer {
    key: hmac::Key,
}

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Signer(***)")
    }
}

impl Signer {
    pub fn new(secret: &[u8]) -> Self {
        Self {
            key: hmac::Key::new(hmac::HMAC_SHA256, secret),
        }
    }

    fn message(ts: i64, body: &[u8]) -> Vec<u8> {
        let mut m = format!("{ts}.").into_bytes();
        m.extend_from_slice(body);
        m
    }

    /// The header value for `body` sent at `ts` (unix seconds).
    pub fn sign(&self, ts: i64, body: &[u8]) -> String {
        let tag = hmac::sign(&self.key, &Self::message(ts, body));
        format!("t={ts},v1={}", hex::encode(tag.as_ref()))
    }

    /// Checks a header value against `body` at `now` (unix seconds).
    pub fn verify(
        &self,
        header: Option<&str>,
        body: &[u8],
        now: i64,
    ) -> Result<(), SignatureError> {
        let header = header.ok_or(SignatureError::Missing)?;
        let mut ts = None;
        let mut sigs = Vec::new();
        for part in header.split(',') {
            match part.trim().split_once('=') {
                Some(("t", v)) => ts = v.parse::<i64>().ok(),
                Some(("v1", v)) => {
                    sigs.push(hex::decode(v).map_err(|_| SignatureError::Malformed)?)
                }
                _ => {}
            }
        }
        let ts = ts.ok_or(SignatureError::Malformed)?;
        if sigs.is_empty() {
            return Err(SignatureError::Malformed);
        }
        if (now - ts).abs() > TOLERANCE_SECS {
            return Err(SignatureError::Stale);
        }
        let msg = Self::message(ts, body);
        if sigs
            .iter()
            .any(|s| hmac::verify(&self.key, &msg, s).is_ok())
        {
            Ok(())
        } else {
            Err(SignatureError::Mismatch)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_bodies_verify_and_tampering_fails() {
        let s = Signer::new(b"shared secret");
        let body = br#"{"call_id":"c1","input":{"to":"a@b.fr"}}"#;
        let h = s.sign(1_700_000_000, body);
        assert!(h.starts_with("t=1700000000,v1="));
        assert_eq!(s.verify(Some(&h), body, 1_700_000_010), Ok(()));
        let tampered = br#"{"call_id":"c1","input":{"to":"x@evil.fr"}}"#;
        assert_eq!(
            s.verify(Some(&h), tampered, 1_700_000_010),
            Err(SignatureError::Mismatch)
        );
        assert_eq!(
            s.verify(Some(&h), body, 1_700_001_000),
            Err(SignatureError::Stale)
        );
        assert_eq!(
            s.verify(None, body, 1_700_000_000),
            Err(SignatureError::Missing)
        );
        assert_eq!(
            s.verify(Some("v1=00"), body, 1_700_000_000),
            Err(SignatureError::Malformed)
        );
        let other = Signer::new(b"another secret");
        assert_eq!(
            other.verify(Some(&h), body, 1_700_000_010),
            Err(SignatureError::Mismatch)
        );
        // A moved timestamp breaks the signature.
        let moved = h.replace("t=1700000000", "t=1700000005");
        assert_eq!(
            s.verify(Some(&moved), body, 1_700_000_010),
            Err(SignatureError::Mismatch)
        );
        assert_eq!(format!("{s:?}"), "Signer(***)");
    }
}
