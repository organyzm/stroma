// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma`: command-line tool (registration file, model tests, admin calls).
//!
//! Only `--version` and `--help` exist for now.

use std::process::ExitCode;

const USAGE: &str = "usage: stroma [--version | --help]";

fn main() -> ExitCode {
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("--version" | "-V") => {
            println!("stroma {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        None | Some("--help" | "-h") => {
            println!("{USAGE}");
            println!("event namespace: {}", stroma_graph::ns::EVENT_NS);
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("unknown argument: {other}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
