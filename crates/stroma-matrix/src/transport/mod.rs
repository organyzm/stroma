// SPDX-License-Identifier: AGPL-3.0-or-later
//! How Stroma talks to the homeserver: the application-service side
//! (transactions pushed by the homeserver, `appservice`) and the client side
//! used to write to Matrix as @stroma (`client`). A bot transport (an
//! ordinary account instead of an application service) would implement the
//! same `client::MatrixApi` port.

pub mod appservice;
pub mod client;
