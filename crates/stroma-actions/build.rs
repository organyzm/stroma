// SPDX-License-Identifier: AGPL-3.0-or-later
//! Embeds the socle: every folder `actions/stroma/<id>/` (its `action.toml` and
//! its other files) as `manifest::SOCLE`.

use std::fmt::Write as _;
use std::path::Path;
use std::{env, fs};

fn main() {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../actions/stroma");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut dirs: Vec<_> = fs::read_dir(&root)
        .unwrap_or_else(|e| panic!("{}: {e}", root.display()))
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .collect();
    dirs.sort_by_key(|e| e.file_name());
    let mut out = String::from(
        "/// The socle: the actions Stroma ships (`actions/stroma/`).\npub const SOCLE: &[SocleAction] = &[\n",
    );
    for d in dirs {
        let id = d.file_name().to_string_lossy().into_owned();
        let dir = d.path().canonicalize().unwrap();
        println!("cargo:rerun-if-changed={}", dir.display());
        let manifest = dir.join("action.toml");
        assert!(manifest.exists(), "{}: no action.toml", dir.display());
        let mut files: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|f| f.path().is_file() && f.file_name() != "action.toml")
            .collect();
        files.sort_by_key(|f| f.file_name());
        let _ = write!(
            out,
            "    SocleAction {{ id: {id:?}, manifest: include_str!({:?}), files: &[",
            manifest.display().to_string()
        );
        for f in files {
            println!("cargo:rerun-if-changed={}", f.path().display());
            let _ = write!(
                out,
                "({:?}, include_str!({:?})), ",
                f.file_name().to_string_lossy(),
                f.path().display().to_string()
            );
        }
        out.push_str("] },\n");
    }
    out.push_str("];\n");
    let dest = Path::new(&env::var("OUT_DIR").unwrap()).join("socle.rs");
    fs::write(dest, out).unwrap();
}
