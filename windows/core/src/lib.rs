// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K Windows sender core: session, discovery, pairing, capture, the virtual display, the session engine and the
//! headless `panelin5k-send.exe`.
//!
//! Reuse, not copy: the platform-neutral modules of `linux/sender` (planner, convert, pacer,
//! latency and the whole frame loop in `stream`) are compiled straight from their files, so the
//! planner rules, the YUV maths and the flow control stay in one place. Everything that touches
//! the OS (clock, key store, interfaces, sockets, capture, input) is the Windows port in this crate,
//! behind the same module names and signatures the shared files expect.
//!
//! Hardware agnostic by design: no vendor SDK anywhere. Capture is DXGI Desktop Duplication on the
//! adapter that owns the output; the link is found by listening, not by naming a vendor's adapter.
pub mod capture;
pub mod checks;
pub mod ctl;
pub mod discover;
pub mod gpu;
pub mod gpudiff;
pub mod gpunv12;
pub mod pointer;
pub mod topology;
pub mod vdd;
pub mod vdisplay;
pub mod vdproto;
pub mod power;
pub mod dpi;
pub mod display;
pub mod input;
pub mod applog;
pub mod audio;
pub mod engine;
pub mod files;
pub mod session;
pub mod link;
pub mod version;

#[path = "../../../linux/sender/src/convert.rs"]
pub mod convert;
#[path = "../../../linux/sender/src/keepalive.rs"]
pub mod keepalive;
#[path = "../../../linux/sender/src/latency.rs"]
pub mod latency;
#[path = "../../../linux/sender/src/pacer.rs"]
pub mod pacer;
#[path = "../../../linux/sender/src/planner.rs"]
pub mod planner;
#[path = "../../../linux/sender/src/stream.rs"]
pub mod stream;

pub type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;


