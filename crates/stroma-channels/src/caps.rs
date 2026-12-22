// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sheet of capabilities of an adapter: what its service can do. The trunk reads it and never a
//! service's name: posting under another name, editing, how commands are written, creating places,
//! a level above the place (a host), private places, linking by the service's own sign-in.

use serde::{Deserialize, Serialize};

/// How commands are written in the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Commands {
    /// Slash commands declared to the service (Discord).
    Slash,
    /// Words in a message (`!connect`, `link` in private).
    #[default]
    Text,
}

/// The level above a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Host {
    /// No level above the place (Signal: a group is all there is).
    #[default]
    None,
    /// A place lives in a host the connector's account was installed in (Discord: a server).
    Required,
}

/// The markdown dialect of the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Markdown {
    /// CommonMark as Matrix bodies carry it (Discord reads it as it is).
    #[default]
    Commonmark,
    /// No markup: plain text (Signal: styles are ranges, not characters).
    Plain,
}

/// What an adapter can do. Every field has a default that a service without the feature has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Caps {
    /// Post under another name and avatar (Discord: a webhook per channel). Otherwise the author's name
    /// is a prefix of the text ("**Name**: ...").
    pub impersonate: bool,
    /// A message can be edited afterwards; `edit_secs`: for how long (0: always).
    pub edit: bool,
    pub edit_secs: u64,
    pub commands: Commands,
    /// The connector can create a place (a group, a channel).
    pub create_place: bool,
    pub host: Host,
    /// A place can be private and opened to chosen accounts (Discord: channel overwrites).
    pub place_acl: bool,
    /// A person can prove her account with the service's own sign-in (Discord: OAuth, scope identify).
    pub oauth_identity: bool,
    /// The service can import the history of a place (never used: no import, default).
    pub history_import: bool,
    /// Entries into a place can wait for an administrator (Signal: group link with approval).
    pub join_approval: bool,
    /// Longest text of one message (characters); longer texts are cut in several messages.
    pub max_len: usize,
    pub markdown: Markdown,
    /// Messages per second the connector sends at most to one place.
    pub rate: u32,
    /// Without `edit`, how long a message from Matrix waits for its edits before it goes (milliseconds):
    /// only its last state is sent.
    pub coalesce_ms: u64,
    /// The account can show it is writing (Signal: a typing message; Discord: trigger typing).
    pub typing: bool,
    /// The account can tell an author her message was read (Signal: a read receipt; Discord: none).
    pub read_receipts: bool,
    /// The account's private messages can be edited too (`Adapter::direct_edit`): an agent's answer in a
    /// private conversation is then one message, edited while it works, instead of its last state sent
    /// once it stops changing.
    pub direct_edit: bool,
    /// How many times one message can be edited at most (Signal: 10); 0: no bound.
    pub edit_max: u32,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            impersonate: false,
            edit: false,
            edit_secs: 0,
            commands: Commands::Text,
            create_place: false,
            host: Host::None,
            place_acl: false,
            oauth_identity: false,
            history_import: false,
            join_approval: false,
            max_len: 2000,
            markdown: Markdown::Commonmark,
            rate: 1,
            coalesce_ms: 4000,
            typing: false,
            read_receipts: false,
            direct_edit: false,
            edit_max: 0,
        }
    }
}

impl Caps {
    /// May a message sent `age_ms` ago still be edited?
    pub fn can_edit(&self, age_ms: i64) -> bool {
        self.edit && (self.edit_secs == 0 || age_ms <= (self.edit_secs as i64) * 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_reads_with_defaults() {
        let c: Caps =
            serde_json::from_value(serde_json::json!({"edit": true, "edit_secs": 86400})).unwrap();
        assert!(c.can_edit(1000) && !c.can_edit(86_401_000));
        assert!(!c.impersonate && c.commands == Commands::Text && c.host == Host::None);
        assert!(serde_json::from_value::<Caps>(serde_json::json!({"nope": 1})).is_err());
        let always = Caps {
            edit: true,
            ..Caps::default()
        };
        assert!(always.can_edit(i64::MAX / 2));
        assert!(!Caps::default().can_edit(0));
        assert!(!Caps::default().direct_edit && Caps::default().edit_max == 0);
        let c: Caps =
            serde_json::from_value(serde_json::json!({"direct_edit": true, "edit_max": 10}))
                .unwrap();
        assert!(c.direct_edit && c.edit_max == 10);
    }
}
