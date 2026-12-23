// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K-Setup.exe, open-source edition. The files inside come from the folder named by `P5K_PAYLOAD_DIR` when the
//! setup is built (see `windows/BUILDING.md`, "The installer").
#![windows_subsystem = "windows"]
use panelin5k_setup::payload::Payload;
use panelin5k_setup::Setup;

include!(concat!(env!("OUT_DIR"), "/payload_files.rs"));

fn main() {
    Setup::builder(Payload::from_static(PAYLOAD_FILES)).run();
}
