// SPDX-License-Identifier: AGPL-3.0-or-later
//! Matrix events Stroma writes: its own state events (`EVENT_NS.node`,
//! `EVENT_NS.kinds`), the power levels of the rooms it creates, the "Tree"
//! widget. Event types are built from `stroma_graph::ns` only.
//!
//! Public and versioned (`v` in every Stroma state event): clients read
//! them; adding a field is compatible, renaming or removing one is not.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use stroma_graph::ns::{EVENT_NS, event_type};
use stroma_graph::{Node, UserId};

/// Version of the content of Stroma's state events.
pub const STATE_FORMAT_VERSION: u32 = 1;
/// Level of a person who may reorganise a space (move, archive, change kind).
pub const MODERATOR: i64 = 50;
/// Level needed to write structure; only @stroma (creator of room v12) has it.
pub const STRUCTURE: i64 = 100;

pub const WIDGET_TYPE: &str = "im.vector.modular.widgets";
pub const WIDGET_LAYOUT_TYPE: &str = "io.element.widgets.layout";
/// State key and ID of the "Tree" widget.
pub const TREE_WIDGET_ID: &str = "stroma-tree";

/// Matrix event types that only @stroma may write in a room it created
/// (spike stroma-00, Q1): structure, membership rules, widgets, room identity.
pub const STRUCTURE_TYPES: [&str; 18] = [
    "m.room.power_levels",
    "m.space.child",
    "m.space.parent",
    "m.room.join_rules",
    WIDGET_TYPE,
    "m.widget",
    WIDGET_LAYOUT_TYPE,
    "m.room.name",
    "m.room.topic",
    "m.room.avatar",
    "m.room.history_visibility",
    "m.room.encryption",
    "m.room.server_acl",
    "m.room.tombstone",
    "m.room.pinned_events",
    "m.room.canonical_alias",
    "m.room.guest_access",
    "m.room.third_party_invite",
];

/// Stroma's own event names, reserved at level 100 (as state and as messages).
pub const RESERVED_NAMES: [&str; 3] = ["node", "kinds", "policy"];

/// `EVENT_NS.node`: the node a room stands for (state key `""`).
pub fn node_type() -> String {
    event_type("node")
}

/// `EVENT_NS.kinds`: the active kind set, in the rooms of roots (state key `""`).
pub fn kinds_type() -> String {
    event_type("kinds")
}

/// A Stroma event type (`EVENT_NS.*`), whoever sent it.
pub fn is_stroma_type(t: &str) -> bool {
    t.strip_prefix(EVENT_NS)
        .is_some_and(|rest| rest.starts_with('.'))
}

/// Every event type reserved at level 100 in rooms created by @stroma.
pub fn reserved_types() -> Vec<String> {
    let mut out: Vec<String> = STRUCTURE_TYPES.iter().map(|s| (*s).to_owned()).collect();
    out.extend(RESERVED_NAMES.iter().map(|n| event_type(n)));
    out
}

/// Power levels of a room created by @stroma (room v12: @stroma is its
/// creator and is not listed in `users`). People are at 0 unless `users`
/// says otherwise; only @stroma writes structure; moderators (50) may invite;
/// an archived room is read-only (`events_default` 100); `redact` is the
/// kind's (default 100, 50 for its moderators).
pub fn power_levels(users: &BTreeMap<String, i64>, read_only: bool, redact: i64) -> Value {
    let events: Map<String, Value> = reserved_types()
        .into_iter()
        .map(|t| (t, json!(STRUCTURE)))
        .collect();
    json!({
        "users_default": 0,
        "events_default": if read_only { STRUCTURE } else { 0 },
        "state_default": STRUCTURE,
        "invite": MODERATOR,
        "kick": STRUCTURE,
        "ban": STRUCTURE,
        "redact": redact,
        "notifications": { "room": STRUCTURE },
        "events": events,
        "users": users,
    })
}

/// How the power levels of a room created by @stroma differ from what they
/// must be (`users` aside). Empty when they are right.
pub fn power_levels_drift(actual: &Value, read_only: bool, redact: i64) -> Vec<String> {
    let expected = power_levels(&BTreeMap::new(), read_only, redact);
    let mut out = Vec::new();
    for key in [
        "users_default",
        "events_default",
        "state_default",
        "invite",
        "kick",
        "ban",
        "redact",
    ] {
        let a = actual.get(key).and_then(Value::as_i64);
        // Matrix defaults when a key is absent.
        let a = a.unwrap_or(match key {
            "state_default" | "kick" | "ban" | "redact" => 50,
            "invite" => 0,
            _ => 0,
        });
        if Some(a) != expected[key].as_i64() {
            out.push(format!("{key}={a}"));
        }
    }
    for t in reserved_types() {
        let a = actual
            .get("events")
            .and_then(|e| e.get(&t))
            .and_then(Value::as_i64);
        if a != Some(STRUCTURE) {
            out.push(format!("events.{t}={a:?}"));
        }
    }
    out
}

/// The `users` map of a power-levels content.
pub fn users_of(pl: &Value) -> BTreeMap<String, i64> {
    pl.get("users")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(u, l)| Some((u.clone(), l.as_i64()?)))
                .collect()
        })
        .unwrap_or_default()
}

/// Content of `EVENT_NS.node`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeState {
    pub v: u32,
    /// `slug~key`.
    pub id: String,
    pub key: String,
    pub name: String,
    pub kind: String,
    /// Parents, as `slug~key`, the carrier first.
    pub parents: Vec<String>,
    /// Effectively archived (itself or an ancestor).
    pub archived: bool,
    /// `created` or `adopted`.
    pub origin: String,
}

impl NodeState {
    pub fn of(node: &Node, parents: Vec<String>, archived: bool) -> Self {
        let origin = match &node.hydration {
            stroma_graph::Hydration::Ready { origin, .. } => origin.as_str(),
            _ => "created",
        };
        Self {
            v: STATE_FORMAT_VERSION,
            id: node.id().to_string(),
            key: node.key.to_string(),
            name: node.name.clone(),
            kind: node.kind.to_string(),
            parents,
            archived,
            origin: origin.to_owned(),
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// URL of the "Tree" widget for a node. Element fills `$matrix_*`.
pub fn widget_url(public_url: &str, node_key: &str) -> String {
    format!(
        "{}/_stroma/v0/widgets/tree/index.html?node={node_key}&room=$matrix_room_id&user=$matrix_user_id&widgetId=$matrix_widget_id",
        public_url.trim_end_matches('/')
    )
}

/// State content of the "Tree" widget.
pub fn widget_content(public_url: &str, node_key: &str, me: &UserId) -> Value {
    json!({
        "type": "m.custom",
        "id": TREE_WIDGET_ID,
        "name": "Tree",
        "url": widget_url(public_url, node_key),
        "creatorUserId": me.as_str(),
        "data": { "title": "Stroma" },
    })
}

/// Widget ID (and state key) of the generic action widget of a command center.
pub const ACTIONS_WIDGET_ID: &str = "stroma-actions";

/// URL of the generic action widget (stroma-16): a form built from an action's
/// input schema; `action` preselects one. Element fills `$matrix_*`.
pub fn actions_widget_url(public_url: &str, action: &str) -> String {
    format!(
        "{}/_stroma/v0/widgets/action/index.html?action={action}&room=$matrix_room_id&user=$matrix_user_id&widgetId=$matrix_widget_id",
        public_url.trim_end_matches('/')
    )
}

/// State content of the generic action widget.
pub fn actions_widget_content(public_url: &str, me: &UserId) -> Value {
    json!({
        "type": "m.custom",
        "id": ACTIONS_WIDGET_ID,
        "name": "Actions",
        "url": actions_widget_url(public_url, ""),
        "creatorUserId": me.as_str(),
        "data": { "title": "Stroma" },
    })
}

/// State content of a capability's widget (stroma-08).
pub fn capability_widget_content(spec: &stroma_actions::WidgetSpec, me: &UserId) -> Value {
    json!({
        "type": "m.custom",
        "id": spec.id,
        "name": spec.name,
        "url": spec.url,
        "creatorUserId": me.as_str(),
        "data": { "title": spec.name, "capability": spec.capability },
    })
}

/// Clients pin at most this many widgets at the top of a room.
const MAX_PINNED: usize = 3;

/// Element layout: the "Tree" widget pinned at the top of the room, then the
/// widgets of capabilities (`capabilities`: their IDs), side by side, as long
/// as there is room (the others stay in the room's list of widgets).
pub fn widget_layout(capabilities: &[&str]) -> Value {
    let pinned: Vec<&str> = std::iter::once(TREE_WIDGET_ID)
        .chain(capabilities.iter().copied())
        .take(MAX_PINNED)
        .collect();
    let width = 100 / pinned.len();
    let mut widgets = serde_json::Map::new();
    for (index, id) in pinned.iter().enumerate() {
        widgets.insert(
            (*id).to_owned(),
            json!({ "container": "top", "index": index, "width": width, "height": 50 }),
        );
    }
    json!({ "widgets": widgets })
}

/// `m.space.child` / `m.space.parent` content linking to a room.
pub fn link_content(via: &str, canonical: Option<bool>) -> Value {
    let mut v = json!({ "via": [via] });
    if let Some(c) = canonical {
        v["canonical"] = json!(c);
    }
    v
}

/// A link event is live when its content has a non-empty `via`.
pub fn is_live_link(content: &Value) -> bool {
    content
        .get("via")
        .and_then(Value::as_array)
        .is_some_and(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structure_is_reserved_to_level_100() {
        let pl = power_levels(&BTreeMap::new(), false, STRUCTURE);
        assert_eq!(pl["state_default"], 100);
        assert_eq!(pl["users_default"], 0);
        assert_eq!(pl["events_default"], 0);
        assert_eq!(pl["kick"], 100);
        assert_eq!(pl["invite"], MODERATOR);
        for t in [
            "m.space.child",
            "m.room.power_levels",
            "m.room.join_rules",
            WIDGET_TYPE,
        ] {
            assert_eq!(pl["events"][t], 100, "{t}");
        }
        assert_eq!(pl["events"][node_type()], 100);
        assert!(power_levels_drift(&pl, false, STRUCTURE).is_empty());
        assert_eq!(
            power_levels(&BTreeMap::new(), true, STRUCTURE)["events_default"],
            100
        );
    }

    #[test]
    fn redact_follows_the_kind() {
        let pl = power_levels(&BTreeMap::new(), false, MODERATOR);
        assert_eq!(pl["redact"], MODERATOR);
        assert!(power_levels_drift(&pl, false, MODERATOR).is_empty());
        assert_eq!(
            power_levels_drift(&pl, false, STRUCTURE),
            vec!["redact=50".to_owned()]
        );
    }

    #[test]
    fn drift_is_found() {
        let mut pl = power_levels(&BTreeMap::new(), false, STRUCTURE);
        pl["events"]["m.space.child"] = json!(0);
        pl["state_default"] = json!(50);
        let d = power_levels_drift(&pl, false, STRUCTURE);
        assert_eq!(d.len(), 2, "{d:?}");
        assert!(!power_levels_drift(&pl, true, STRUCTURE).is_empty());
    }

    #[test]
    fn event_types_come_from_the_namespace() {
        assert!(node_type().starts_with(EVENT_NS));
        assert!(is_stroma_type(&kinds_type()));
        assert!(!is_stroma_type("m.room.message"));
        assert!(!is_stroma_type(&format!("{EVENT_NS}x.node")));
    }

    #[test]
    fn links_need_a_via() {
        assert!(is_live_link(&link_content("example.org", Some(true))));
        assert!(!is_live_link(&json!({})));
        assert!(!is_live_link(&json!({"via": []})));
    }
}
