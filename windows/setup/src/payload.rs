// SPDX-License-Identifier: GPL-3.0-only
//! What a setup carries: files embedded in the exe, by relative path (`Panelin5K.exe`, `driver/Panelin5KIdd.inf`).
//! Files under `driver/` are the display driver package; every other file is copied into the install folder
//! (a folder structure is kept).
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub struct Payload {
    files: Vec<(String, &'static [u8])>,
}

pub const DRIVER_DIR: &str = "driver/";
/// The signed Virtual Display Driver package.
pub const VDD_DIR: &str = "vdd/";

impl Payload {
    pub fn from_static(files: &'static [(&'static str, &'static [u8])]) -> Payload {
        Payload { files: files.iter().map(|(n, b)| (n.to_string(), *b)).collect() }
    }

    /// For tests and for editions that build the list themselves.
    pub fn from_owned(files: Vec<(String, &'static [u8])>) -> Payload { Payload { files } }

    /// Adds the files of another payload (an edition's own files); a file with the same name replaces the earlier one.
    pub fn merge(mut self, other: Payload) -> Payload {
        for (n, b) in other.files {
            match self.files.iter_mut().find(|(m, _)| *m == n) { Some(slot) => slot.1 = b, None => self.files.push((n, b)) }
        }
        self
    }

    pub fn is_empty(&self) -> bool { self.files.is_empty() }
    pub fn get(&self, name: &str) -> Option<&'static [u8]> { self.files.iter().find(|(n, _)| n == name).map(|(_, b)| *b) }
    pub fn has(&self, name: &str) -> bool { self.get(name).is_some() }
    pub fn total_bytes(&self) -> u64 { self.files.iter().map(|(_, b)| b.len() as u64).sum() }

    /// The files that go into the install folder (everything except the driver package).
    pub fn program_files(&self) -> impl Iterator<Item = (&str, &'static [u8])> + '_ {
        self.files.iter().filter(|(n, _)| !n.starts_with(DRIVER_DIR) && !n.starts_with(VDD_DIR)).map(|(n, b)| (n.as_str(), *b))
    }

    /// The driver package's files (names without the folder).
    pub fn driver_files(&self) -> impl Iterator<Item = (&str, &'static [u8])> + '_ {
        self.files.iter().filter_map(|(n, b)| n.strip_prefix(DRIVER_DIR).map(|r| (r, *b)))
    }

    pub fn has_driver(&self) -> bool { self.driver_files().any(|(n, _)| n.to_ascii_lowercase().ends_with(".inf")) }

    pub fn has_vdd(&self) -> bool { self.files.iter().any(|(n, _)| n.starts_with(VDD_DIR) && n.to_ascii_lowercase().ends_with(".inf")) }

    /// Writes the driver package into `dir` and returns the path of its `.inf`.
    pub fn extract_driver(&self, dir: &Path) -> Result<PathBuf, String> { Self::extract(self.driver_files(), dir) }

    /// The same for the Virtual Display Driver package.
    pub fn extract_vdd(&self, dir: &Path) -> Result<PathBuf, String> {
        Self::extract(self.files.iter().filter_map(|(n, b)| n.strip_prefix(VDD_DIR).map(|r| (r, *b))), dir)
    }

    fn extract<'a>(files: impl Iterator<Item = (&'a str, &'static [u8])>, dir: &Path) -> Result<PathBuf, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let mut inf = None;
        for (n, b) in files {
            let p = dir.join(n);
            std::fs::write(&p, b).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
            if n.to_ascii_lowercase().ends_with(".inf") { inf = Some(p); }
        }
        inf.ok_or_else(|| "the driver package has no .inf file".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static F: &[(&str, &[u8])] = &[("Panelin5K.exe", b"app"), ("sub/x.dll", b"dll"), ("driver/Panelin5KIdd.inf", b"inf"), ("driver/panelin5kidd.cat", b"cat")];

    #[test]
    fn the_vdd_package_is_no_program_file() {
        static V: &[(&str, &[u8])] = &[("vdd/MttVDD.inf", b"i"), ("app.exe", b"a")];
        let p = Payload::from_static(V);
        assert!(p.has_vdd() && !p.has_driver());
        assert_eq!(p.program_files().map(|(n, _)| n).collect::<Vec<_>>(), ["app.exe"]);
    }

    #[test]
    fn splits_program_files_from_the_driver() {
        let p = Payload::from_static(F);
        assert_eq!(p.program_files().map(|(n, _)| n).collect::<Vec<_>>(), ["Panelin5K.exe", "sub/x.dll"]);
        assert_eq!(p.driver_files().map(|(n, _)| n).collect::<Vec<_>>(), ["Panelin5KIdd.inf", "panelin5kidd.cat"]);
        assert!(p.has_driver());
        assert_eq!(p.total_bytes(), 3 + 3 + 3 + 3);
        assert!(Payload::default().is_empty() && !Payload::default().has_driver());
    }

    #[test]
    fn merge_replaces_by_name() {
        static G: &[(&str, &[u8])] = &[("Panelin5K.exe", b"official"), ("p5k_camera.dll", b"cam")];
        let p = Payload::from_static(F).merge(Payload::from_static(G));
        assert_eq!(p.get("Panelin5K.exe"), Some(&b"official"[..]));
        assert!(p.has("p5k_camera.dll") && p.has("sub/x.dll"));
        assert_eq!(p.program_files().count(), 3);
    }

    #[test]
    fn extracts_the_driver() {
        let d = std::env::temp_dir().join(format!("p5k-setup-payload-{}", std::process::id()));
        let inf = Payload::from_static(F).extract_driver(&d).unwrap();
        assert!(inf.ends_with("Panelin5KIdd.inf") && inf.exists() && d.join("panelin5kidd.cat").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
