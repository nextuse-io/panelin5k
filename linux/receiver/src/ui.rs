// SPDX-License-Identifier: GPL-3.0-only
//! What the daemon needs from the user interface. The full-screen SAS display lives in the renderer;
//! until then `ConsoleUi` prints the code to stdout and the log.
pub trait Ui: Send + Sync {
    /// Show the 6-digit pairing code full screen (or as loud as possible) until `hide_sas`.
    fn show_sas(&self, code: &str, sender_name: &str);
    fn hide_sas(&self);
    /// A sender connected (`Some(name)`) or disconnected (`None`).
    fn session(&self, _sender: Option<&str>) {}
}

pub struct ConsoleUi;
impl Ui for ConsoleUi {
    fn show_sas(&self, code: &str, sender_name: &str) {
        println!("\n=== PAIRING: {sender_name} wants to connect. Type this code on the sender:  {code} ===\n");
    }
    fn hide_sas(&self) {}
    fn session(&self, sender: Option<&str>) {
        match sender { Some(n) => log::info!("session started with {n}"), None => log::info!("session ended") }
    }
}
