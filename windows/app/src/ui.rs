// SPDX-License-Identifier: GPL-3.0-only
//! The flyout's HTML, CSS and JS, embedded in the exe and served to the WebView through a custom protocol.
//! One HTML + JS file per section under `ui/sections/`; this table fixes their order in the flyout.

const SECTIONS: &[(&str, &str, &str)] = &[
    ("status", include_str!("../ui/sections/status.html"), include_str!("../ui/sections/status.js")),
    ("session", include_str!("../ui/sections/session.html"), include_str!("../ui/sections/session.js")),
    ("receivers", include_str!("../ui/sections/receivers.html"), include_str!("../ui/sections/receivers.js")),
    ("mic_camera", include_str!("../ui/sections/mic_camera.html"), include_str!("../ui/sections/mic_camera.js")),
    ("files", include_str!("../ui/sections/files.html"), include_str!("../ui/sections/files.js")),
    ("advanced", include_str!("../ui/sections/advanced.html"), include_str!("../ui/sections/advanced.js")),
    ("footer", include_str!("../ui/sections/footer.html"), include_str!("../ui/sections/footer.js")),
];

/// A section an edition adds to the flyout, shown above the built-in ones. `html` holds `<section id="sec-<id>">`, `js`
/// registers it with `P5K.section('<id>', ...)`.
#[derive(Clone, Copy, Debug)]
pub struct Section { pub id: &'static str, pub html: &'static str, pub js: &'static str }

static BANNER: std::sync::OnceLock<Section> = std::sync::OnceLock::new();
/// Adds a section at the top of the flyout (call before the first page is served).
pub fn register_banner(s: Section) { let _ = BANNER.set(s); }

static SLOTS: std::sync::Mutex<Vec<Section>> = std::sync::Mutex::new(Vec::new());
/// Fills one of the built-in slots (a section id of the table above that is empty in this edition, such as `mic_camera`)
/// with the edition's own html and js. Call before the first page is served.
pub fn register_slot(s: Section) { SLOTS.lock().unwrap().push(s); }
fn slot(id: &str) -> Option<Section> { SLOTS.lock().unwrap().iter().find(|s| s.id == id).copied() }

pub fn index_html() -> String {
    let banner = BANNER.get();
    let sections: String = banner.map(|b| b.html).into_iter().chain(SECTIONS.iter().map(|s| slot(s.0).map_or(s.1, |o| o.html))).collect::<Vec<_>>().join("\n");
    let scripts: String = banner.map(|b| b.id).into_iter().chain(SECTIONS.iter().map(|s| s.0)).map(|id| format!("<script src=\"/sections/{id}.js\"></script>")).collect::<Vec<_>>().join("\n");
    include_str!("../ui/index.html").replace("<!--SECTIONS-->", &sections).replace("<!--SCRIPTS-->", &scripts)
}

/// Pages of an optional second window, registered by the edition (the flyout's own assets come first in `asset`'s fallthrough).
static EXTRA: std::sync::OnceLock<fn(&str) -> Option<(&'static str, Vec<u8>)>> = std::sync::OnceLock::new();
pub fn register_assets(f: fn(&str) -> Option<(&'static str, Vec<u8>)>) { let _ = EXTRA.set(f); }

/// (content type, body) for a request path.
pub fn asset(path: &str) -> Option<(&'static str, Vec<u8>)> {
    let path = path.split('?').next().unwrap_or("");
    if let Some(f) = EXTRA.get() { if let Some(a) = f(path) { return Some(a); } }
    match path {
        "/" | "/index.html" => Some(("text/html; charset=utf-8", index_html().into_bytes())),
        "/style.css" => Some(("text/css; charset=utf-8", include_str!("../ui/style.css").as_bytes().to_vec())),
        "/latency.js" => Some(("text/javascript; charset=utf-8", include_str!("../ui/latency.js").as_bytes().to_vec())),
        "/settings.html" => Some(("text/html; charset=utf-8", include_str!("../ui/settings.html").as_bytes().to_vec())),
        "/settings.js" => Some(("text/javascript; charset=utf-8", include_str!("../ui/settings.js").as_bytes().to_vec())),
        "/settings.css" => Some(("text/css; charset=utf-8", include_str!("../ui/settings.css").as_bytes().to_vec())),
        "/notices.txt" => Some(("text/plain; charset=utf-8", crate::setup::notices_text().into_bytes())),
        "/app.js" => Some(("text/javascript; charset=utf-8", include_str!("../ui/app.js").as_bytes().to_vec())),
        p => {
            let name = p.strip_prefix("/sections/")?.strip_suffix(".js")?;
            if let Some(b) = BANNER.get().filter(|b| b.id == name) { return Some(("text/javascript; charset=utf-8", b.js.as_bytes().to_vec())); }
            SECTIONS.iter().find(|s| s.0 == name).map(|s| ("text/javascript; charset=utf-8", slot(name).map_or(s.2, |o| o.js).as_bytes().to_vec()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_contains_every_section_and_script_once() {
        let h = index_html();
        for (id, _, _) in SECTIONS {
            assert_eq!(h.matches(&format!("id=\"sec-{id}\"")).count(), 1, "section {id}");
            assert_eq!(h.matches(&format!("/sections/{id}.js")).count(), 1, "script {id}");
        }
        assert!(!h.contains("<!--SECTIONS-->") && !h.contains("<!--SCRIPTS-->"));
    }

    #[test]
    fn assets_resolve() {
        assert!(asset("/").is_some());
        assert!(asset("/style.css").is_some());
        assert!(asset("/latency.js").is_some());
        for p in ["/settings.html", "/settings.js", "/settings.css", "/notices.txt"] { assert!(asset(p).is_some(), "{p}"); }
        assert!(asset("/sections/receivers.js").is_some());
        register_assets(|p| (p == "/extra.html").then(|| ("text/html", b"x".to_vec())));
        assert!(asset("/extra.html").is_some());
        assert!(asset("/sections/nosuch.js").is_none());
        assert!(asset("/../secret").is_none());
    }
}
