// SPDX-License-Identifier: AGPL-3.0-or-later
//! The common model of messages: what every adapter turns its service's events into, and what it is
//! given to send. Identifiers of the outside are opaque strings; an adapter chooses stable ones (Signal:
//! the account's ACI, never its number; Discord: the user's ID).

use serde::{Deserialize, Serialize};

/// A person of the outside service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ExtUser {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
}

/// A file attached to a message: where to fetch it (an URL the adapter can read, or an mxc:// URI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub url: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub size: u64,
}

/// Something that happened in the outside service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Inbound {
    /// A message. `place`: `None` for a private conversation with the connector's account.
    Message {
        place: Option<String>,
        id: String,
        author: ExtUser,
        text: String,
        /// Outside accounts mentioned.
        #[serde(default)]
        mentions: Vec<String>,
        #[serde(default)]
        reply_to: Option<String>,
        #[serde(default)]
        attachments: Vec<Attachment>,
    },
    Edit {
        place: Option<String>,
        id: String,
        author: ExtUser,
        text: String,
    },
    Delete {
        place: Option<String>,
        id: String,
        #[serde(default)]
        author: Option<ExtUser>,
    },
    Reaction {
        place: Option<String>,
        id: String,
        author: ExtUser,
        key: String,
        #[serde(default)]
        remove: bool,
    },
    /// A command declared to the service (slash), already parsed by it.
    Command {
        place: Option<String>,
        author: ExtUser,
        name: String,
        #[serde(default)]
        args: String,
        /// Where to answer (the adapter's own handle: an interaction).
        #[serde(default)]
        reply: Option<String>,
    },
    /// The connector's account was added to a place (`admin`: it may filter entries).
    Added {
        place: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        admin: bool,
    },
    /// Someone asks to enter a place (the account is an administrator: it decides).
    JoinRequest { place: String, user: ExtUser },
    /// Someone entered a place.
    Joined { place: String, user: ExtUser },
    /// Someone left a place (no role is taken away: default).
    Left { place: String, user: ExtUser },
}

impl Inbound {
    pub fn place(&self) -> Option<&str> {
        match self {
            Self::Message { place, .. }
            | Self::Edit { place, .. }
            | Self::Delete { place, .. }
            | Self::Reaction { place, .. }
            | Self::Command { place, .. } => place.as_deref(),
            Self::Added { place, .. }
            | Self::JoinRequest { place, .. }
            | Self::Joined { place, .. }
            | Self::Left { place, .. } => Some(place),
        }
    }
}

/// A message to post in a place (or a private conversation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Outgoing {
    /// The text, in the service's dialect, already cut to its length.
    pub text: String,
    /// Under this name and avatar (adapters with `impersonate`); `None`: as the connector's account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_user: Option<ExtUser>,
    /// Outside accounts the text mentions (each adapter writes them its own way).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// The outside message it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

/// A place created by the connector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    pub place: String,
    pub name: String,
    /// A link to enter it, when the service has one.
    #[serde(default)]
    pub invite: Option<String>,
}

/// Where a created place goes: its host, and its group in the host (Discord: a category per node of
/// the first level under the organisation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PlaceSpec {
    pub name: String,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    /// Private: nobody sees it but the accounts opened with `set_acl`.
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub topic: Option<String>,
}

/// What a sign-in with the service proved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthProof {
    pub user: ExtUser,
    /// The host the account was installed in (an installation).
    #[serde(default)]
    pub host: Option<String>,
}
