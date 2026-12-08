// SPDX-License-Identifier: AGPL-3.0-or-later
//! Who calls the API.
//!
//! A person (or a widget acting for them) proves their Matrix identity with
//! an OpenID token from **their own** homeserver
//! (`/_matrix/client/v3/user/{userId}/openid/request_token`), exchanged at
//! `POST /_stroma/v0/login/openid` for a Stroma session token (a bearer
//! token, in memory, lost when the daemon restarts: clients log in again).

pub mod openid;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use stroma_graph::Actor;

/// A live session: who, until when, and which actions it may call
/// (`None`: any; a bounded token handed to a capability has a list).
#[derive(Debug, Clone)]
struct Session {
    actor: Actor,
    until: Instant,
    scope: Option<Vec<String>>,
}

/// Sessions issued after an OpenID check, and bounded tokens handed to
/// capabilities (stroma-capabilities) to call back the API for a person.
#[derive(Debug, Clone)]
pub struct Sessions {
    inner: Arc<Mutex<HashMap<String, Session>>>,
    ttl: Duration,
}

impl Sessions {
    pub fn new(ttl: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            ttl,
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// A new session for `actor`; returns its bearer token.
    pub fn issue(&self, actor: Actor) -> String {
        self.insert("stv0_", actor, self.ttl, None)
    }

    /// A bounded token: `actor` for `ttl` only, allowed to call the
    /// actions of `scope` only (exact names or `prefix.*`); reading stays
    /// open. Its actor is trusted by the server only (never a device).
    pub fn issue_scoped(&self, actor: Actor, ttl: Duration, scope: Vec<String>) -> String {
        let mut actor = actor;
        actor.proof = stroma_graph::Proof::Server;
        self.insert("stcap_", actor, ttl, Some(scope))
    }

    fn insert(
        &self,
        prefix: &str,
        actor: Actor,
        ttl: Duration,
        scope: Option<Vec<String>>,
    ) -> String {
        let token = format!(
            "{prefix}{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let now = Instant::now();
        let mut m = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, s| s.until > now);
        m.insert(
            token.clone(),
            Session {
                actor,
                until: now + ttl,
                scope,
            },
        );
        token
    }

    /// The actor of a live session.
    pub fn actor(&self, token: &str) -> Option<Actor> {
        let m = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        m.get(token)
            .filter(|s| s.until > Instant::now())
            .map(|s| s.actor.clone())
    }

    /// Whether the session may call `action` (always, unless bounded).
    pub fn allows(&self, token: &str, action: &str) -> bool {
        let m = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        m.get(token).is_some_and(|s| match &s.scope {
            None => true,
            Some(list) => list.iter().any(|p| match p.strip_suffix(".*") {
                Some(prefix) => action
                    .strip_prefix(prefix)
                    .is_some_and(|r| r.starts_with('.')),
                None => p == action,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stroma_graph::UserId;

    #[test]
    fn sessions_expire() {
        let s = Sessions::new(Duration::from_secs(60));
        let a = Actor::person(UserId::parse("@alice:example.org").unwrap());
        let t = s.issue(a.clone());
        assert_eq!(s.actor(&t), Some(a.clone()));
        assert_eq!(s.actor("nope"), None);
        let s = Sessions::new(Duration::ZERO);
        let t = s.issue(a);
        assert_eq!(s.actor(&t), None);
    }

    #[test]
    fn bounded_tokens_call_only_their_scope() {
        let s = Sessions::new(Duration::from_secs(60));
        let a = Actor::person(UserId::parse("@bob:example.org").unwrap())
            .from_device("DEV", stroma_graph::IdentityTrust::Verified);
        let t = s.issue_scoped(
            a.clone(),
            Duration::from_secs(60),
            vec!["space.create".into(), "role.*".into()],
        );
        assert!(t.starts_with("stcap_"));
        let got = s.actor(&t).unwrap();
        assert_eq!(got.user, a.user);
        assert!(
            got.proof.is_server(),
            "a bounded token never carries a device proof"
        );
        assert!(s.allows(&t, "space.create"));
        assert!(s.allows(&t, "role.grant"));
        assert!(!s.allows(&t, "space.archive"));
        assert!(!s.allows(&t, "roles.grant"));
        let open = s.issue(a);
        assert!(s.allows(&open, "space.archive"));
        let gone = s.issue_scoped(
            Actor::person(UserId::parse("@bob:example.org").unwrap()),
            Duration::ZERO,
            vec!["space.create".into()],
        );
        assert_eq!(s.actor(&gone), None);
    }
}
