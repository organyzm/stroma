// SPDX-License-Identifier: AGPL-3.0-or-later
//! Suspended calls (stroma-06): a call the Gate held, waiting for a decision.
//!
//! The core keeps the call and its invariants: who may decide (the holders of
//! the permission `by` on the node, or one person for `by: self`), until when,
//! and that it runs at most once after approval. A flow (the approval flow of
//! stroma-approval) only orchestrates: it asks people, reminds them, cancels
//! the wait; it never decides. Rows live in the store, written in the same
//! transactions as the call journal ([`GraphTx`](super::store::GraphTx)).

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actor::{Actor, UserId};
use crate::ids::NodeKey;

/// Who may decide on a held call.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approver {
    /// Anyone holding this permission on the call's node (`by: manage`).
    Permission(String),
    /// This person only (`by: self`: the person an agent acts for).
    User(UserId),
    /// Any one of these people (`by: owners`: the owners the administrator
    /// named at installation, `stroma init --owner`; the setup of the
    /// organisation and the instance's own settings wait for one of them).
    Users(Vec<UserId>),
}

impl fmt::Display for Approver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Permission(p) => write!(f, "{p}"),
            Self::User(u) => write!(f, "{u}"),
            Self::Users(_) => f.write_str("owners"),
        }
    }
}

/// What a decision on a held call needs (oz-confirmations).
///
/// - `device` (the default): a person's own device, its identity verified (rule R3): the server's word
///   is never enough. Every device-only action (the model's `device:`) and every rule without
///   `confirm: server` stays here.
/// - `server`: the person's session is enough (an application without a verified device, or a linked
///   channel answering for her): what an agent asked for her and the model marks `confirm: server`.
///   Only this level may be answered from outside (Signal, Discord), and only this level may be
///   allowed for good ("always allow here").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    #[default]
    Device,
    Server,
}

impl Level {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::Server => "server",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "device" => Some(Self::Device),
            "server" => Some(Self::Server),
            _ => None,
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An agreement given for good ("always allow here", oz-confirmations): what `user`'s agent may do
/// for her without asking again, `action` on `node` and below it (down to a barrier). Only for
/// calls of level `server`; she takes it back when she wants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    pub id: String,
    pub user: UserId,
    pub action: String,
    pub node: NodeKey,
    /// The decision that gave it (`approval.decide` with `always`).
    pub call_id: String,
    pub at_ms: i64,
}

/// Where a held call stands.
///
/// pending → approved → running → done | failed; pending → rejected |
/// expired | cancelled. Only `pending` accepts a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeldState {
    Pending,
    Approved,
    Running,
    Done,
    Failed,
    Rejected,
    Expired,
    Cancelled,
}

impl HeldState {
    pub const ALL: [Self; 8] = [
        Self::Pending,
        Self::Approved,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Rejected,
        Self::Expired,
        Self::Cancelled,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.as_str() == s)
    }

    /// No decision and no execution will change it any more.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Done | Self::Failed | Self::Rejected | Self::Expired | Self::Cancelled
        )
    }
}

impl fmt::Display for HeldState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A held call, as the core records it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeldCall {
    pub call_id: String,
    pub action: String,
    /// Who asked (as checked by the entry).
    pub actor: Actor,
    pub input: Value,
    /// The node the decision is about (the call's main target).
    pub node: Option<NodeKey>,
    pub by: Approver,
    /// Why it is held, for people.
    pub reason: String,
    pub state: HeldState,
    pub held_at_ms: i64,
    /// From this instant on, no decision is accepted: the call expires.
    pub expires_at_ms: i64,
    /// Who decided (approved or rejected), checked from their device.
    pub decided_by: Option<Actor>,
    pub decided_at_ms: Option<i64>,
    /// A note of the decider, or why it was cancelled, failed or expired.
    pub note: Option<String>,
    /// Output of the execution, once done.
    pub output: Option<Value>,
    /// The flow orchestrating the wait (its name) and its own state.
    pub flow: String,
    pub flow_state: Value,
    pub updated_at_ms: i64,
    /// What a decision needs (`device` when absent: rows written before this level existed).
    #[serde(default)]
    pub level: Level,
}

/// One line of the history of a held call (`held_log`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldEvent {
    pub call_id: String,
    pub at_ms: i64,
    /// `held`, `solicited`, `reminded`, `approved`, `rejected`, `expired`,
    /// `cancelled`, `done`, `failed`, `refused` (a decision the core did not
    /// accept), `flow` (a note of the flow).
    pub event: String,
    /// Who (a Matrix ID, or `flow:<name>`).
    pub by: Option<String>,
    pub detail: Option<String>,
}

/// A message asking a person to decide (sent by the flow; a reply to it is a
/// decision on that call).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Solicitation {
    /// The event ID of the message in the person's command center.
    pub event_id: String,
    pub call_id: String,
    pub user: UserId,
    pub room_id: String,
    pub at_ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_round_trip() {
        for s in HeldState::ALL {
            assert_eq!(HeldState::parse(s.as_str()), Some(s));
        }
        assert!(!HeldState::Pending.is_final() && !HeldState::Approved.is_final());
        assert!(HeldState::Expired.is_final() && HeldState::Done.is_final());
    }

    #[test]
    fn approvers_keep_full_ids() {
        let a = Approver::User(UserId::parse("@lea:acme.example").unwrap());
        let text = serde_json::to_string(&a).unwrap();
        assert_eq!(text, r#"{"user":"@lea:acme.example"}"#);
        assert_eq!(serde_json::from_str::<Approver>(&text).unwrap(), a);
        let p: Approver = serde_json::from_str(r#"{"permission":"manage"}"#).unwrap();
        assert_eq!(p.to_string(), "manage");
    }
}
