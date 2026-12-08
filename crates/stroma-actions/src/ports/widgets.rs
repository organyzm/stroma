// SPDX-License-Identifier: AGPL-3.0-or-later
//! Widgets: which screens of capabilities a room shows (stroma-08).
//!
//! A capability may offer a widget (`[widget]` of its manifest). The Matrix
//! projection asks this port which widgets belong in the room of a node (the
//! capabilities enabled there, on the node or above) and in a command room
//! (direct message with Stroma, no node); stroma-capabilities answers it. A
//! widget never does more than the person: it signs in with their OpenID token
//! and calls the API like any client.

use std::fmt;

use async_trait::async_trait;
use stroma_graph::NodeKey;

/// Prefix of the state keys (and widget IDs) of capability widgets.
pub const CAPABILITY_WIDGET_PREFIX: &str = "stroma-cap-";

/// One widget to show in a room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetSpec {
    /// Widget ID and state key (`stroma-cap-<capability>`).
    pub id: String,
    /// Its title in the client.
    pub name: String,
    /// Its URL, with the `$matrix_*` variables the client fills.
    pub url: String,
    /// The capability it belongs to.
    pub capability: String,
}

impl WidgetSpec {
    /// The ID of a capability's widget.
    pub fn id_of(capability: &str) -> String {
        format!("{CAPABILITY_WIDGET_PREFIX}{capability}")
    }
}

#[async_trait]
pub trait Widgets: Send + Sync + fmt::Debug {
    /// The widgets of the capabilities that hold on `node` (enabled there or
    /// above), in a stable order.
    async fn at(&self, node: &NodeKey) -> Result<Vec<WidgetSpec>, String>;

    /// The widgets of a command room (direct message with Stroma): every
    /// capability offering one, without a node (the widget lets the person
    /// pick a space where it is enabled).
    fn everywhere(&self) -> Vec<WidgetSpec>;
}

/// No capability widget (no capability loaded, tests).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoWidgets;

#[async_trait]
impl Widgets for NoWidgets {
    async fn at(&self, _node: &NodeKey) -> Result<Vec<WidgetSpec>, String> {
        Ok(Vec::new())
    }

    fn everywhere(&self) -> Vec<WidgetSpec> {
        Vec::new()
    }
}
