// SPDX-License-Identifier: GPL-3.0-only
// Embeds the payload and the administrator manifest into Panelin5K-Setup.exe.
//
// P5K_PAYLOAD_DIR names a folder; every file in it (subfolders included, e.g. `driver\`) is embedded with
// `include_bytes!` and listed in `payload_files.rs`. Without it the setup is built empty (it says so when run), which
// keeps `cargo test` and `cargo build` of the workspace working. P5K_VERSION sets the product version (default: the
// crate's).
use std::path::{Path, PathBuf};

fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            walk(&p, base, out);
        } else {
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            out.push((rel, p));
        }
    }
}

fn main() {
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("payload_files.rs");
    let mut files = Vec::new();
    if let Some(dir) = std::env::var_os("P5K_PAYLOAD_DIR").filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        walk(&dir, &dir, &mut files);
        println!("cargo:rerun-if-changed={}", dir.display());
        for (_, p) in &files {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
    let mut src = String::from("pub static PAYLOAD_FILES: &[(&str, &[u8])] = &[\n");
    for (rel, p) in &files {
        src.push_str(&format!("    ({:?}, include_bytes!({:?})),\n", rel, p.to_string_lossy()));
    }
    src.push_str("];\n");
    std::fs::write(out, src).unwrap();
    println!("cargo:rerun-if-env-changed=P5K_PAYLOAD_DIR");
    let ver = std::env::var("P5K_VERSION").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap());
    println!("cargo:rustc-env=P5K_SETUP_VERSION={ver}");
    println!("cargo:rerun-if-env-changed=P5K_VERSION");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let m = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("panelin5k-setup.manifest");
        println!("cargo:rustc-link-arg-bin=Panelin5K-Setup=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=Panelin5K-Setup=/MANIFESTUAC:NO");
        println!("cargo:rustc-link-arg-bin=Panelin5K-Setup=/MANIFESTINPUT:{}", m.display());
        println!("cargo:rerun-if-changed={}", m.display());
    }
}
