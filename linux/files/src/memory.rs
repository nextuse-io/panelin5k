// SPDX-License-Identifier: GPL-3.0-only
//! What a host remembers between sessions: the files already exchanged, with the version (mtime, size) that was
//! exchanged. A host whose engine only lives while a session is up (the senders) starts each session with an empty
//! ledger, so everything in the drop folder counts as "dropped earlier" and goes across, received files included.
//! Seeding the ledger from this memory keeps a file that arrived (or was sent) from going across again after a
//! reconnect or a restart; a file edited since no longer matches and is offered like any other change.
//!
//! Plain text, one entry per line: `<mtime_ns> <size> <folder-relative path>`, after a header naming the folder.
use super::stat_key;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

const HEADER: &str = "panelin5k-files-memory 1";

/// The remembered files of `root` that are still in the folder in the remembered version. Unreadable, foreign or
/// other-folder memory gives an empty map.
pub fn load(memory: &Path, root: &Path) -> HashMap<PathBuf, (u64, u64)> {
    let mut out = HashMap::new();
    let Ok(text) = std::fs::read_to_string(memory) else { return out };
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) { return out; }
    if lines.next() != Some(&format!("root {}", root.display())) { return out; }
    for l in lines {
        let mut p = l.splitn(3, ' ');
        let (Some(m), Some(s), Some(rel)) = (p.next(), p.next(), p.next()) else { continue };
        let (Ok(m), Ok(s)) = (m.parse::<u64>(), s.parse::<u64>()) else { continue };
        let rel = PathBuf::from(rel);
        if stat_key(&root.join(&rel)).ok() == Some((m, s)) { out.insert(rel, (m, s)); }
    }
    out
}

/// Writes the memory (atomically: a temporary file, then a rename). Paths with a line break are not remembered.
pub fn save(memory: &Path, root: &Path, ledger: &HashMap<PathBuf, (u64, u64)>) -> std::io::Result<()> {
    let mut entries: Vec<_> = ledger.iter().filter_map(|(p, k)| { let s = p.to_str()?; (!s.contains('\n')).then(|| (s.to_string(), *k)) }).collect();
    entries.sort();
    let mut text = format!("{HEADER}\nroot {}\n", root.display());
    for (rel, (m, s)) in entries { text.push_str(&format!("{m} {s} {rel}\n")); }
    if let Some(d) = memory.parent() { std::fs::create_dir_all(d)?; }
    let tmp = memory.with_extension("tmp");
    { let mut f = std::fs::File::create(&tmp)?; f.write_all(text.as_bytes())?; f.sync_all()?; }
    std::fs::rename(&tmp, memory)
}
