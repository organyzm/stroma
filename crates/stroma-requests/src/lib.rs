// SPDX-License-Identifier: AGPL-3.0-or-later
//! Requests the homeserver cannot forge (stroma-05), the command center and
//! Impulse (stroma-16).
//!
//! A person's **command center**, the encrypted room with Stroma's device (`@stroma_device`,
//! an account of the application service's exclusive namespace, created with
//! MSC4190: [`device`]) is the one conversation encrypted for Stroma (D4). A
//! message there is a request: rule R3 ([`trust`]) checks, at the moment of
//! the request, that it came from a device its owner signed, with the
//! identity Stroma trusts (`tofu` or `verified`), and that its key was not
//! imported or forwarded; then [`request::Processor`] hands it to the single
//! write path (`Pipeline::call`) with an actor checked from that device
//! ([`stroma_graph::Proof::Device`]). Authorization is untouched: the model
//! decides as for any call; a Gate ([`gate::DeviceGate`]) only keeps the
//! actions of the model's `device:` list for device-checked callers.
//!
//! Each person also has **Impulse**, a second encrypted room with Stroma's
//! device, where the approvals asked of them and their news arrive (a decision
//! is a reply or a poll's answer). A command that misses fields opens its
//! form, a thread of questions ([`form`]); a secret is typed on a one-time
//! page ([`secret`]), never in a message.
//!
//! Identities are verified by emojis, confirmed by a human on the
//! verification page ([`verify`], HTTPS, not Matrix), or by the vouch of a
//! verified owner (`member.vouch`, [`vouch`]).
//!
//! Federation (designed for, not tested): a person of another homeserver has
//! their keys and cross-signing fetched through federation by the homeserver;
//! the same rule R3 applies, nothing here assumes a local account.

pub mod client;
pub mod device;
pub mod form;
pub mod gate;
pub mod request;
pub mod secret;
pub mod store;
pub mod trust;
pub mod verify;
pub mod vouch;

pub use client::{DeviceClient, DeviceHandle, DeviceSettings, run};
pub use form::Forms;
pub use gate::DeviceGate;
pub use request::{Answer, Attachment, Incoming, Outgoing, Processor};
pub use secret::SecretLinks;
pub use store::{MemRequestStore, PgRequestStore, RequestStore};
pub use trust::{Evidence, IdentityMode, Link, Verdict};
pub use vouch::{IdentityVerifier, RequestsExecutor};
