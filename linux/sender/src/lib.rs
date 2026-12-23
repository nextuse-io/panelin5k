// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K Linux sender: extends a Hyprland desktop onto an Panelin5K receiver.
pub mod audio;
pub mod capture;
pub mod convert;
pub mod ctl;
pub mod discover;
pub mod files;
pub mod input;
pub mod keepalive;
pub mod latency;
pub mod link;
pub mod pacer;
pub mod planner;
pub mod stream;
pub mod vdisplay;

pub type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
