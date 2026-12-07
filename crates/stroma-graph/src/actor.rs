// SPDX-License-Identifier: AGPL-3.0-or-later
//! Who calls an action: a full Matrix user ID, from any homeserver.
//!
//! Nothing here assumes a "local" server: the server of a person is the part
//! of their ID after the first `:` (federation is designed for, not tested).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ids::IdError;

/// A full Matrix user ID `@localpart:server_name` (server name with optional
/// port, IPv4, IPv6 literal or DNS name).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct UserId(String);

impl UserId {
    pub fn parse(s: &str) -> Result<Self, IdError> {
        let err = || IdError::UserId(s.to_owned());
        if s.len() > 255 || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(err());
        }
        let rest = s.strip_prefix('@').ok_or_else(err)?;
        let (local, server) = rest.split_once(':').ok_or_else(err)?;
        if local.is_empty() || !valid_server_name(server) {
            return Err(err());
        }
        Ok(Self(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn localpart(&self) -> &str {
        let rest = &self.0[1..];
        rest.split_once(':').map_or(rest, |(l, _)| l)
    }

    /// The homeserver of this person, taken from the ID itself.
    pub fn server_name(&self) -> &str {
        self.0.split_once(':').map_or("", |(_, s)| s)
    }
}

fn valid_port(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 5
        && p.bytes().all(|b| b.is_ascii_digit())
        && p.parse::<u32>().is_ok_and(|n| n <= 65535)
}

fn valid_server_name(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix('[') {
        let Some((v6, after)) = rest.split_once(']') else {
            return false;
        };
        let v6_ok = !v6.is_empty()
            && v6
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
        return v6_ok && (after.is_empty() || after.strip_prefix(':').is_some_and(valid_port));
    }
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (s, None),
    };
    !host.is_empty()
        && host.len() <= 230
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        && port.is_none_or(valid_port)
}

impl TryFrom<String> for UserId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<UserId> for String {
    fn from(u: UserId) -> String {
        u.0
    }
}

impl FromStr for UserId {
    type Err = IdError;
    fn from_str(s: &str) -> Result<Self, IdError> {
        Self::parse(s)
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A person or an agent acting for a person (an agent never approves:
/// enforced by stroma-approval).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    #[default]
    Person,
    Agent,
}

impl ActorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Agent => "agent",
        }
    }
}

/// The caller of an action, as checked by the entry it came through.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Actor {
    pub user: UserId,
    #[serde(default)]
    pub kind: ActorKind,
}

impl Actor {
    pub fn person(user: UserId) -> Self {
        Self {
            user,
            kind: ActorKind::Person,
        }
    }

    pub fn agent(user: UserId) -> Self {
        Self {
            user,
            kind: ActorKind::Agent,
        }
    }

    pub fn is_agent(&self) -> bool {
        self.kind == ActorKind::Agent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_ids_of_any_server() {
        for (id, server) in [
            ("@alice:acme.example", "acme.example"),
            ("@dupont:bakery.fr", "bakery.fr"),
            ("@bob:matrix.org:8448", "matrix.org:8448"),
            ("@carla:[2001:db8::1]:8448", "[2001:db8::1]:8448"),
            ("@dan:192.0.2.10", "192.0.2.10"),
            ("@_stroma_bot:localhost", "localhost"),
        ] {
            let u = UserId::parse(id).unwrap();
            assert_eq!(u.server_name(), server, "{id}");
        }
        assert_eq!(
            UserId::parse("@bob:matrix.org:8448").unwrap().localpart(),
            "bob"
        );
    }

    #[test]
    fn invalid_user_ids() {
        for bad in [
            "alice:acme.example",
            "@:acme.example",
            "@alice",
            "@alice:",
            "@al ice:x.y",
            "@a:x:99999",
            "@a:[zz]",
        ] {
            assert!(UserId::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn actor_serde_defaults_to_person() {
        let a: Actor = serde_json::from_str(r#"{"user":"@eve:other.example"}"#).unwrap();
        assert_eq!(a.kind, ActorKind::Person);
        assert!(!a.is_agent());
        assert!(Actor::agent(a.user.clone()).is_agent());
    }
}
