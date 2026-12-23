// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K.exe, the open-source edition of the Windows sender: what you get when you build this repository.
#![windows_subsystem = "windows"]

fn main() {
    panelin5k_app::App::builder().run();
}
