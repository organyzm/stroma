// SPDX-License-Identifier: AGPL-3.0-or-later
//! How Stroma talks to the homeserver. Today only the application-service
//! side (transactions pushed by the homeserver); the client side used to write
//! to Matrix (`bot.rs`) comes with the projection (stroma-03).

pub mod appservice;
