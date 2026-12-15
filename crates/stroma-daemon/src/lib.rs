// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stroma daemon: reads the configuration, chooses the implementations of
//! every port (`wiring`), starts the background workers and serves HTTP.

pub mod channels;
pub mod config;
pub mod flows;
pub mod health;
pub mod import;
pub mod inbox;
pub mod instance;
pub mod matrix_state;
pub mod remote;
pub mod setup;
pub mod telemetry;
pub mod transfer;
pub mod wiring;
pub mod workers;
