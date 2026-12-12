// SPDX-License-Identifier: AGPL-3.0-or-later
//! Embeds the socle: every folder `actions/stroma/<id>/` (its `action.toml`, its
//! other files and those of its `widget/`, named `widget/<file>`) as `manifest::SOCLE`.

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
        let mut files: Vec<(String, std::path::PathBuf)> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|f| f.path().is_file() && f.file_name() != "action.toml")
            .map(|f| (f.file_name().to_string_lossy().into_owned(), f.path()))
            .collect();
        // Its screen in the Actions widget (stroma-18): `widget/`, one level.
        let widget = dir.join("widget");
        if widget.is_dir() {
            println!("cargo:rerun-if-changed={}", widget.display());
            for f in fs::read_dir(&widget).unwrap().filter_map(Result::ok) {
                if f.path().is_file() {
                    files.push((
                        format!("widget/{}", f.file_name().to_string_lossy()),
                        f.path(),
                    ));
                }
            }
        }
        files.sort();
        let _ = write!(
            out,
            "    SocleAction {{ id: {id:?}, manifest: include_str!({:?}), files: &[",
            manifest.display().to_string()
        );
        for (name, path) in files {
            println!("cargo:rerun-if-changed={}", path.display());
            let _ = write!(
                out,
                "({:?}, include_str!({:?})), ",
                name,
                path.canonicalize().unwrap().display().to_string()
            );
        }
        out.push_str("] },\n");
    }
    out.push_str("];\n");
    let dest = Path::new(&env::var("OUT_DIR").unwrap()).join("socle.rs");
    fs::write(dest, out).unwrap();
}
