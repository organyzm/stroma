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
///
/// `Carried`: a sub-call a capability made with the bounded token of a call
/// the person sent from her device (D123): the device-only actions the
/// capability declared (`calls`) run without asking her device again. It
/// counts for the model's `device` list only, never for what needs the
/// device itself (a decision, a vouch: [`Proof::identity`] is `None`), and
/// never for an agent (the bounded token of an agent's call carries nothing).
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
    Carried {
        /// The device the call that handed the token was sent from.
        device: String,
        identity: IdentityTrust,
        /// The call (of a capability) whose bounded token made this one.
        call: String,
    },
}

impl Proof {
    pub fn is_server(&self) -> bool {
        matches!(self, Self::Server)
    }

    /// The identity trust of a call checked from the device itself (never a
    /// carried proof: what needs the device itself refuses it).
    pub fn identity(&self) -> Option<IdentityTrust> {
        match self {
            Self::Server | Self::Carried { .. } => None,
            Self::Device { identity, .. } => Some(*identity),
        }
    }

    /// Whether this proof came through a capability's bounded token.
    pub fn is_carried(&self) -> bool {
        matches!(self, Self::Carried { .. })
    }

    /// The call whose bounded token carried this proof.
    pub fn through(&self) -> Option<&str> {
        match self {
            Self::Carried { call, .. } => Some(call),
            _ => None,
        }
    }

    /// What the bounded token handed with the call `call_id` carries for its
    /// sub-calls: a device proof becomes a carried one (a carried one stays
    /// the first device's, named by the newest call); none from the server.
    pub fn carried_by(&self, call_id: &str) -> Proof {
        match self {
            Self::Server => Self::Server,
            Self::Device { device, identity }
            | Self::Carried {
                device, identity, ..
            } => Self::Carried {
                device: device.clone(),
                identity: *identity,
                call: call_id.to_owned(),
            },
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

    /// Checked from a device of the person (rule R3), not only by the server
    /// (directly, or carried by the bounded token of a call sent from it).
    pub fn is_device_checked(&self) -> bool {
        !self.proof.is_server()
    }

    /// The caller a capability's bounded token stands for, for its call
    /// `call_id` (D123): the same person, rights and agent; her device proof
    /// carried to the sub-calls only when she herself sent the call from her
    /// device; an agent's call (for a person or for itself) carries none.
    pub fn for_bounded_token(&self, call_id: &str) -> Actor {
        let mut a = self.clone();
        a.proof = if self.is_agent() || self.agent.is_some() {
            Proof::Server
        } else {
            self.proof.carried_by(call_id)
        };
        a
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
    fn a_bounded_token_carries_the_device_proof_of_its_person_only() {
        let bob = UserId::parse("@bob:acme.example").unwrap();
        let eve = UserId::parse("@stroma_agent_eve:other.example").unwrap();
        // From the session: nothing to carry.
        let t = Actor::person(bob.clone()).for_bounded_token("c1");
        assert!(t.proof.is_server() && !t.is_device_checked());
        // From her device: carried, named by the call, never a device's own proof.
        let d = Actor::person(bob.clone()).from_device("DEV", IdentityTrust::Verified);
        let t = d.for_bounded_token("c1");
        assert!(t.is_device_checked() && t.proof.is_carried());
        assert_eq!(t.proof.through(), Some("c1"));
        assert_eq!(
            t.proof.identity(),
            None,
            "a decision or a vouch never counts it"
        );
        assert_eq!(t.user, bob);
        // A sub-call of a sub-call keeps the first device, names the newest call.
        let t2 = t.for_bounded_token("c2");
        assert_eq!(
            t2.proof,
            Proof::Carried {
                device: "DEV".into(),
                identity: IdentityTrust::Verified,
                call: "c2".into()
            }
        );
        let text = serde_json::to_string(&t2).unwrap();
        assert!(
            text.contains(
                r#""proof":{"via":"carried","device":"DEV","identity":"verified","call":"c2"}"#
            ),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<Actor>(&text).unwrap(), t2);
        // An agent gains nothing: for a person, or for itself from its own device.
        let mut a = Actor::agent_for(bob.clone(), eve.clone());
        a.proof = Proof::Device {
            device: "DEV".into(),
            identity: IdentityTrust::Verified,
        };
        assert!(a.for_bounded_token("c3").proof.is_server());
        let own = Actor::agent(eve).from_device("EVEDEV", IdentityTrust::Verified);
        assert!(own.for_bounded_token("c4").proof.is_server());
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
