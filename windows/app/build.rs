// SPDX-License-Identifier: GPL-3.0-only
// Puts the output of `git describe` into the build (shown in About). Without git or a repository (a copied tree) it
// stays empty; P5K_BUILD_ID in the environment overrides it.
fn main() {
    let id = std::env::var("P5K_BUILD_ID").ok().filter(|s| !s.is_empty()).or_else(|| {
        let o = std::process::Command::new("git").args(["describe", "--tags", "--always", "--dirty"]).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty())
    }).unwrap_or_default();
    println!("cargo:rustc-env=P5K_BUILD_ID={id}");
    println!("cargo:rerun-if-env-changed=P5K_BUILD_ID");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
}
