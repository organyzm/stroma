// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tuples as written to OpenFGA, and how a Matrix user ID becomes an OpenFGA
//! object ID.
//!
//! OpenFGA IDs cannot hold `:`, `#` or `@` safely, and a Matrix ID has all
//! of them (`@bob:acme.example`), from any homeserver: user IDs are
//! percent-encoded (reversible, nothing assumed about the server).

use std::fmt;

use serde::{Deserialize, Serialize};
use stroma_graph::{NodeKey, UserId};

/// `object#relation@subject`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Tuple {
    pub object: String,
    pub relation: String,
    pub subject: String,
}

impl Tuple {
    pub fn new(object: String, relation: &str, subject: String) -> Self {
        Self {
            object,
            relation: relation.to_owned(),
            subject,
        }
    }
}

impl fmt::Display for Tuple {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}@{}", self.object, self.relation, self.subject)
    }
}

/// `node:<key>`.
pub fn node_object(key: &NodeKey) -> String {
    format!("node:{}", key.as_str())
}

/// `user:<encoded Matrix ID>`.
pub fn user_object(user: &UserId) -> String {
    format!("user:{}", encode(user.as_str()))
}

/// Every signed-in person (`public`).
pub const ANY_USER: &str = "user:*";

/// Percent-encoding of everything but `[A-Za-z0-9._~-]`.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The reverse of [`encode`].
pub fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_ids_of_any_server_encode_reversibly() {
        for id in [
            "@bob:acme.example",
            "@carla:matrix.other.org:8448",
            "@dan:[2001:db8::1]:8448",
            "@eve_agent:192.0.2.7",
            "@=40weird%id:example.org",
        ] {
            let u = UserId::parse(id).unwrap();
            let o = user_object(&u);
            let enc = o.strip_prefix("user:").unwrap();
            assert!(!enc.contains([':', '@', '#', '*', ' ']), "{o}");
            assert_eq!(decode(enc).as_deref(), Some(id));
        }
        // Two servers, same localpart: two subjects.
        let a = user_object(&UserId::parse("@bob:a.example").unwrap());
        let b = user_object(&UserId::parse("@bob:b.example").unwrap());
        assert_ne!(a, b);
    }
}
