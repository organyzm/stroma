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

/// How Stroma trusts the master key of the person behind a checked device
/// (stroma-requests): pinned on first use, or verified (emojis or QR on the
/// verification page, or the vouch of a verified owner).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityTrust {
    Tofu,
    Verified,
}

impl IdentityTrust {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Tofu => "tofu",
            Self::Verified => "verified",
        }
    }
}

/// What the entry checked about where a call comes from.
///
/// `Server`: the homeserver said so (the sender of an unencrypted command, a
/// session opened with an OpenID token). `Device`: an end-to-end encrypted
/// request from the person's own device, checked by rule R3 (stroma-requests):
/// the homeserver cannot forge it. The Authorizer does not look at it; a Gate
/// may require it for some actions (the model's `device` list).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "via", rename_all = "snake_case")]
pub enum Proof {
    #[default]
    Server,
    Device {
        /// The device ID of the sender (a device of `Actor::user`).
        device: String,
        identity: IdentityTrust,
    },
}

impl Proof {
    pub fn is_server(&self) -> bool {
        matches!(self, Self::Server)
    }

    /// The identity trust of a device-checked call.
    pub fn identity(&self) -> Option<IdentityTrust> {
        match self {
            Self::Server => None,
            Self::Device { identity, .. } => Some(*identity),
        }
    }
}

/// The caller of an action, as checked by the entry it came through.
///
/// `user` is whose rights the call uses. A person calls as themselves. An
/// agent acting for a person under a delegation (stroma-mcp) calls with
/// `user` = that person, `kind` = agent and `agent` = the agent's own
/// account: the Authorizer then judges the person's rights (a delegation never
/// exceeds them) and a Gate checks the delegation. An agent account calling for
/// itself (no delegation: `[agents] users`, the fallback of stroma-06) has
/// `user` = its own account and no `agent`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Actor {
    pub user: UserId,
    #[serde(default)]
    pub kind: ActorKind,
    /// Absent in the journal for server-trusted calls (the default).
    #[serde(default, skip_serializing_if = "Proof::is_server")]
    pub proof: Proof,
    /// The agent's own account when an agent acts for `user` (a delegation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<UserId>,
}

impl Actor {
    pub fn person(user: UserId) -> Self {
        Self {
            user,
            kind: ActorKind::Person,
            proof: Proof::Server,
            agent: None,
        }
    }

    /// An agent account calling for itself (its own rights only).
    pub fn agent(user: UserId) -> Self {
        Self {
            user,
            kind: ActorKind::Agent,
            proof: Proof::Server,
            agent: None,
        }
    }

    /// The agent `agent` acting for `person` (under a delegation, checked by
    /// a Gate): the person's rights, never more; never a device proof.
    pub fn agent_for(person: UserId, agent: UserId) -> Self {
        Self {
            user: person,
            kind: ActorKind::Agent,
            proof: Proof::Server,
            agent: Some(agent),
        }
    }

    /// The account that actually made the call: the agent's when an agent
    /// acts for someone, else `user`.
    pub fn caller(&self) -> &UserId {
        self.agent.as_ref().unwrap_or(&self.user)
    }

    /// The same caller, checked from one of their devices.
    pub fn from_device(mut self, device: impl Into<String>, identity: IdentityTrust) -> Self {
        self.proof = Proof::Device {
            device: device.into(),
            identity,
        };
        self
    }

    pub fn is_agent(&self) -> bool {
        self.kind == ActorKind::Agent
    }

    /// Checked from a device of the person (rule R3), not only by the server.
    pub fn is_device_checked(&self) -> bool {
        !self.proof.is_server()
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
        assert!(!a.is_device_checked());
        // Server-trusted calls are journaled as before (no `proof` member).
        assert!(!serde_json::to_string(&a).unwrap().contains("proof"));
    }

    #[test]
    fn an_agent_acts_with_the_rights_of_its_person() {
        let bob = UserId::parse("@bob:acme.example").unwrap();
        let eve = UserId::parse("@stroma_agent_eve:other.example").unwrap();
        let a = Actor::agent_for(bob.clone(), eve.clone());
        assert!(a.is_agent() && !a.is_device_checked());
        assert_eq!(a.user, bob);
        assert_eq!(a.caller(), &eve);
        let text = serde_json::to_string(&a).unwrap();
        assert!(
            text.contains(r#""agent":"@stroma_agent_eve:other.example""#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<Actor>(&text).unwrap(), a);
        // A person (or an agent for itself) is journaled without the member.
        let p = Actor::person(bob.clone());
        assert_eq!(p.caller(), &bob);
        assert!(!serde_json::to_string(&p).unwrap().contains("agent"));
    }

    #[test]
    fn device_proof_round_trips() {
        let a = Actor::person(UserId::parse("@alice:acme.example").unwrap())
            .from_device("ABCDEFGH", IdentityTrust::Verified);
        let text = serde_json::to_string(&a).unwrap();
        assert!(
            text.contains(r#""proof":{"via":"device","device":"ABCDEFGH","identity":"verified"}"#),
            "{text}"
        );
        let back: Actor = serde_json::from_str(&text).unwrap();
        assert_eq!(back, a);
        assert!(back.is_device_checked());
        assert_eq!(back.proof.identity(), Some(IdentityTrust::Verified));
    }
}
