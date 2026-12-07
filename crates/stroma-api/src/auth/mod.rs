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

/// Sessions issued after an OpenID check.
#[derive(Debug, Clone)]
pub struct Sessions {
    inner: Arc<Mutex<HashMap<String, (Actor, Instant)>>>,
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
        let token = format!(
            "stv0_{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let now = Instant::now();
        let mut m = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, (_, until)| *until > now);
        m.insert(token.clone(), (actor, now + self.ttl));
        token
    }

    /// The actor of a live session.
    pub fn actor(&self, token: &str) -> Option<Actor> {
        let m = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        m.get(token)
            .filter(|(_, until)| *until > Instant::now())
            .map(|(a, _)| a.clone())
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
}
