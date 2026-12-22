// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an adapter does for the trunk: the transport of one account of one service (a bot, a number),
//! the translation of its events into the common model ([`crate::model`]) and back. The trunk never
//! names a service: it reads [`Adapter::caps`].

use std::collections::HashMap;
use std::fmt;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::caps::Caps;
use crate::model::{Created, ExtUser, Inbound, OAuthProof, Outgoing, PlaceSpec};

/// An error of the outside service (said to people as it is, never with a secret).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AdapterError {
    #[error("{0} is not offered by this service")]
    Unsupported(&'static str),
    #[error("the service refused: {0}")]
    Refused(String),
    #[error("the service cannot be reached: {0}")]
    Unavailable(String),
}

pub type AdapterResult<T> = Result<T, AdapterError>;

/// Where an adapter sends what happens: its events, in order.
pub type Events = mpsc::Sender<Inbound>;

#[async_trait]
pub trait Adapter: Send + Sync + fmt::Debug {
    /// The service's name, for identities (a person linked through one account of a service is linked
    /// for every account of it) and for people ("discord"): never matched by the trunk.
    fn platform(&self) -> &str;
    /// The name shown to people (`[[channels.accounts]] name`).
    fn label(&self) -> &str;
    fn caps(&self) -> Caps;
    /// A word of the connector's sentences for this service: `identity` (what a person links: "Signal
    /// number"), `place` ("group"); `None`: the trunk's own (`[[channels.accounts]] words` win).
    fn word(&self, what: &str, lang: crate::commands::Lang) -> Option<&'static str> {
        let _ = (what, lang);
        None
    }

    /// Runs the transport until the end: events go to `events`. Reconnects by itself.
    async fn run(&self, events: Events);

    /// Posts a message; its outside ID.
    async fn send(&self, place: &str, msg: &Outgoing) -> AdapterResult<String>;
    async fn edit(&self, place: &str, id: &str, msg: &Outgoing) -> AdapterResult<()>;
    async fn delete(&self, place: &str, id: &str) -> AdapterResult<()>;
    async fn react(&self, place: &str, id: &str, key: &str) -> AdapterResult<()>;
    /// A private message to a person.
    async fn direct(&self, user: &str, text: &str) -> AdapterResult<()>;
    /// The same, with the outside ID of the message when the service gives it (a question whose
    /// answer may quote it or react to it, oz-confirmations).
    /// Whether a direct message of the account can be edited afterwards (`direct_reply`, `direct_edit`):
    /// an agent's answer in a private conversation then goes out at once and is edited in place.
    fn direct_edits(&self) -> bool {
        false
    }

    /// A direct message answering one of hers (`reply_to`: its id, quoted when the service can); its id.
    async fn direct_reply(
        &self,
        user: &str,
        text: &str,
        reply_to: Option<&str>,
    ) -> AdapterResult<Option<String>> {
        let _ = reply_to;
        self.direct_id(user, text).await
    }

    /// A direct message of the account replaced by a new text (the quote of `reply_to` kept).
    async fn direct_edit(
        &self,
        user: &str,
        id: &str,
        text: &str,
        reply_to: Option<&str>,
    ) -> AdapterResult<()> {
        let _ = (user, id, text, reply_to);
        Err(AdapterError::Refused(
            "direct messages are not edited here".into(),
        ))
    }

    async fn direct_id(&self, user: &str, text: &str) -> AdapterResult<Option<String>> {
        self.direct(user, text).await.map(|()| None)
    }
    /// What identifies a message whoever names it: the ID the account got when it sent it and the one
    /// a reply or a reaction names may differ (Signal: `self:<ts>` and `<account's ACI>:<ts>`). By
    /// default the ID itself.
    fn message_key(&self, id: &str) -> String {
        id.to_owned()
    }
    /// Shows that the account is writing (`on`), or stops showing it, in a place or, without a place,
    /// in the private conversation with `user` (`typing`). A service without a way to stop it lets
    /// it fade by itself (a few seconds).
    async fn typing(&self, place: Option<&str>, user: &str, on: bool) -> AdapterResult<()> {
        let _ = (place, user, on);
        Err(AdapterError::Unsupported("typing"))
    }
    /// Tells the author of a message (`id`, in a place or in private) that it was read
    /// (`read_receipts`).
    async fn read(&self, place: Option<&str>, author: &str, id: &str) -> AdapterResult<()> {
        let _ = (place, author, id);
        Err(AdapterError::Unsupported("read receipts"))
    }
    /// The answer to a slash command (`reply`: the handle the command came with), seen by its author only.
    async fn answer(&self, reply: &str, text: &str) -> AdapterResult<()> {
        let _ = (reply, text);
        Err(AdapterError::Unsupported("answers to commands"))
    }

    /// The people of a place, as far as the account sees them.
    async fn members(&self, place: &str) -> AdapterResult<Vec<ExtUser>>;
    /// Is the account an administrator of the place (it may then filter entries)?
    async fn is_admin(&self, place: &str) -> AdapterResult<bool>;
    async fn approve_join(&self, place: &str, user: &str, accept: bool) -> AdapterResult<()> {
        let _ = (place, user, accept);
        Err(AdapterError::Unsupported("entries waiting for approval"))
    }

    async fn create_place(&self, spec: &PlaceSpec) -> AdapterResult<Created> {
        let _ = spec;
        Err(AdapterError::Unsupported("creating places"))
    }
    /// The place's description (its topic), when the service has one.
    async fn describe(&self, place: &str, text: &str) -> AdapterResult<()>;
    /// The accounts allowed to see a private place (`place_acl`): exactly these.
    async fn set_acl(&self, place: &str, allowed: &[String]) -> AdapterResult<()> {
        let _ = (place, allowed);
        Err(AdapterError::Unsupported("private places"))
    }
    /// Moves a created place to another group of its host.
    async fn move_place(&self, place: &str, host: &str, group: Option<&str>) -> AdapterResult<()> {
        let _ = (place, host, group);
        Err(AdapterError::Unsupported("groups of places"))
    }
    /// A created place read-only, put away in the host's archives (default: rather than deleted).
    async fn archive_place(&self, place: &str, host: Option<&str>) -> AdapterResult<()> {
        let _ = (place, host);
        Err(AdapterError::Unsupported("archives"))
    }
    async fn rename_place(&self, place: &str, name: &str) -> AdapterResult<()> {
        let _ = (place, name);
        Err(AdapterError::Unsupported("renaming places"))
    }
    /// The account leaves the place (or stops serving it, where it cannot leave).
    async fn leave(&self, place: &str) -> AdapterResult<()>;

    /// Where people join a place, asked again after its creation (an invitation link); `None` when the
    /// service gives none.
    async fn invite(&self, place: &str) -> AdapterResult<Option<String>> {
        let _ = place;
        Ok(None)
    }
    /// How people reach the account in private, for applications that tell them (a phone number and its
    /// link): public facts of the configuration only, never a secret.
    fn contact(&self) -> Option<Value> {
        None
    }

    /// The address of the service's sign-in (`oauth_identity`; an installation in a host when
    /// `install`), coming back to `redirect` with `state`.
    fn oauth_url(&self, state: &str, redirect: &str, install: bool) -> AdapterResult<String> {
        let _ = (state, redirect, install);
        Err(AdapterError::Unsupported("sign-in with the service"))
    }
    /// What the sign-in proved (the code and the query of the way back).
    async fn oauth_finish(
        &self,
        code: &str,
        redirect: &str,
        query: &HashMap<String, String>,
    ) -> AdapterResult<OAuthProof> {
        let _ = (code, redirect, query);
        Err(AdapterError::Unsupported("sign-in with the service"))
    }
}
