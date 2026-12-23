// SPDX-License-Identifier: GPL-3.0-only
//! Notifications when a file arrives: a Windows toast.
//!
//! An unpackaged app needs an AppUserModelID (AUMID) for toasts. [`init`] sets it on the process and registers
//! `HKCU\Software\Classes\AppUserModelId\<AUMID>` (display name), which is enough for toasts to show under the name "Panelin5K";
//! the installer additionally creates a Start-menu shortcut carrying the same AUMID, which
//! also lists the app in the notification settings with its icon. When a toast cannot be shown (notifications off, no AUMID
//! registration, Focus Assist rules out of our hands) the text goes to `fallback`, which shows it inside the flyout.
//!
//! Several files arriving together become one toast.
use panelin5k_windows::applog;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Registry::{RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ};
use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

/// The app's AppUserModelID: the installer's shortcut must carry exactly this.
pub const AUMID: &str = "Panelin5K.Sender";
const DISPLAY_NAME: &str = "Panelin5K";
const QUIET_WINDOW: Duration = Duration::from_millis(1200);

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

/// Call once at start-up, before any window exists.
pub fn init() {
    unsafe {
        let r = SetCurrentProcessExplicitAppUserModelID(wide(AUMID).as_ptr());
        if r != 0 { applog::warn(&format!("notify: cannot set the AppUserModelID (0x{r:08x})")); }
        let mut key: HKEY = std::ptr::null_mut();
        let path = wide(&format!("Software\\Classes\\AppUserModelId\\{AUMID}"));
        if RegCreateKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, std::ptr::null(), &mut key, std::ptr::null_mut()) == 0 {
            let (name, value) = (wide("DisplayName"), wide(DISPLAY_NAME));
            RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, value.as_ptr() as *const u8, (value.len() * 2) as u32);
            RegCloseKey(key);
        } else {
            applog::warn("notify: cannot register the AppUserModelID in the registry");
        }
    }
}

pub fn xml_escape(s: &str) -> String {
    s.chars().map(|c| match c { '&' => "&amp;".into(), '<' => "&lt;".into(), '>' => "&gt;".into(), '"' => "&quot;".into(), '\'' => "&apos;".into(), c => c.to_string() }).collect()
}

/// (title, body) for files that arrived from `peer`.
pub fn summary(peer: &str, names: &[String]) -> (String, String) {
    let peer = if peer.is_empty() { "the iMac" } else { peer };
    match names {
        [one] => ("File received".into(), format!("{one} from {peer}")),
        many => (format!("{} files received", many.len()), format!("from {peer}: {}", short_list(many))),
    }
}

fn short_list(names: &[String]) -> String {
    let shown: Vec<&str> = names.iter().take(3).map(String::as_str).collect();
    let more = names.len().saturating_sub(3);
    if more > 0 { format!("{}, and {more} more", shown.join(", ")) } else { shown.join(", ") }
}

pub fn toast_xml(title: &str, body: &str) -> String {
    format!("<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>", xml_escape(title), xml_escape(body))
}

fn show_toast(title: &str, body: &str) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager};
    let e = |x: windows::core::Error| x.to_string();
    let xml = XmlDocument::new().map_err(e)?;
    xml.LoadXml(&HSTRING::from(toast_xml(title, body))).map_err(e)?;
    let toast = ToastNotification::CreateToastNotification(&xml).map_err(e)?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID)).map_err(e)?;
    if notifier.Setting().map_err(e)? != NotificationSetting::Enabled { return Err("notifications are turned off for Panelin5K".into()); }
    notifier.Show(&toast).map_err(e)
}

/// Whether Windows lets the app show notifications (`None`: could not tell).
pub fn enabled() -> Option<bool> {
    use windows::core::HSTRING;
    use windows::UI::Notifications::{NotificationSetting, ToastNotificationManager};
    let n = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID)).ok()?;
    n.Setting().ok().map(|s| s == NotificationSetting::Enabled)
}

pub struct Notifier { tx: Sender<(String, String)> }

impl Notifier {
    /// `fallback` gets the text when no toast could be shown.
    pub fn start(fallback: impl Fn(String) + Send + 'static) -> Notifier {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new().name("notify".into()).spawn(move || worker(rx, fallback));
        Notifier { tx }
    }

    /// A file arrived from `peer`.
    pub fn arrived(&self, peer: &str, name: &str) { let _ = self.tx.send((peer.to_string(), name.to_string())); }
}

fn worker(rx: Receiver<(String, String)>, fallback: impl Fn(String)) {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let mut warned = false;
    while let Ok((peer, first)) = rx.recv() {
        let mut names = vec![first];
        let until = Instant::now() + QUIET_WINDOW;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) { Ok((_, n)) => names.push(n), Err(_) => break }
        }
        let (title, body) = summary(&peer, &names);
        match show_toast(&title, &body) {
            Ok(()) => applog::info(&format!("notify: toast shown ({body})")),
            Err(e) => {
                if !warned { warned = true; applog::warn(&format!("notify: no toast ({e}); the notice appears in the flyout")); }
                fallback(format!("{title}: {body}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_is_escaped() {
        assert_eq!(xml_escape("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&apos;");
        let x = toast_xml("T", "x</text><text>evil");
        assert_eq!(x.matches("<text>").count(), 2);
        assert!(x.contains("&lt;/text&gt;"));
    }

    #[test]
    fn summaries() {
        assert_eq!(summary("iMac", &["a.txt".into()]), ("File received".into(), "a.txt from iMac".into()));
        let many: Vec<String> = (1..=5).map(|i| format!("f{i}")).collect();
        let (t, b) = summary("", &many);
        assert_eq!(t, "5 files received");
        assert_eq!(b, "from the iMac: f1, f2, f3, and 2 more");
    }
}
