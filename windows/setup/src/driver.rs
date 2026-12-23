// SPDX-License-Identifier: GPL-3.0-only
//! The display driver package: who signed it, whether Windows will load it, and `pnputil` output parsing.
//!
//! Windows loads a driver only when its catalog is signed through Microsoft (attestation or WHQL) or the PC is in
//! test-signing mode. A self-built package is signed with a certificate the builder made, so it needs test signing.
//! That mode is a boot setting: the setup never turns it on (repository rule for installers). It looks at the
//! signature first and, when Windows would refuse the driver, skips the driver and says why.

/// Who signed the driver's catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    /// No signature in the catalog (or no catalog).
    Unsigned,
    /// A certificate issued through Microsoft is in the signature.
    Microsoft,
    /// Signed by someone else (the publisher's name): a self-made or a commercial code-signing certificate.
    Other(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Install,
    Skip(String),
}

/// What to do with a package that has this signature on a PC where test signing is `test_signing` (None: unknown).
pub fn decide(sig: &Signature, test_signing: Option<bool>) -> Decision {
    match sig {
        Signature::Microsoft => Decision::Install,
        Signature::Unsigned => Decision::Skip(
            "The display driver in this setup is not signed, so Windows would not load it. Panelin5K is installed without the virtual display driver. \
             If you built Panelin5K yourself, see windows\\BUILDING.md, section \"The driver\", for how to sign and install it (it needs test signing).".into()),
        Signature::Other(who) => match test_signing {
            Some(true) => Decision::Install,
            _ => Decision::Skip(format!(
                "The display driver in this setup is signed by \"{who}\", not through Microsoft (a self-built driver). Windows loads such a driver only in test-signing mode, \
                 which changes boot settings and shows a \"Test Mode\" watermark. This setup never turns that on by itself. Panelin5K is installed without the driver; \
                 to use a self-built driver, read windows\\BUILDING.md, section \"The driver\", turn test signing on yourself if you want it, then run this setup again.")),
        },
    }
}

/// Text of `pnputil /enum-drivers`: the published names (`oem12.inf`) of packages whose original name is `original`.
/// Works without knowing the language of the labels: a block is the lines up to a blank line; the original name is the
/// value of any line, the published name the value that looks like `oemNN.inf`.
pub fn published_names(enum_drivers: &str, original: &str) -> Vec<String> {
    let mut out = Vec::new();
    for block in enum_drivers.replace("\r\n", "\n").split("\n\n") {
        let values: Vec<String> = block.lines().filter_map(|l| l.split_once(':').map(|(_, v)| v.trim().to_string())).collect();
        if values.iter().any(|v| v.eq_ignore_ascii_case(original)) {
            if let Some(p) = values.iter().find(|v| is_oem_inf(v)) { out.push(p.to_ascii_lowercase()); }
        }
    }
    out
}

pub fn is_oem_inf(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.strip_prefix("oem").and_then(|r| r.strip_suffix(".inf")).is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// The first `oemNN.inf` in pnputil's output (what `/add-driver` published).
pub fn first_published(output: &str) -> Option<String> {
    output.split(|c: char| c.is_whitespace() || c == ':').map(|t| t.trim_matches(['.', ',', '"'])).find(|t| t.to_ascii_lowercase().ends_with(".inf") && is_oem_inf(t)).map(|t| t.to_ascii_lowercase())
        .or_else(|| output.split_whitespace().find(|t| is_oem_inf(t.trim_end_matches('.'))).map(|t| t.trim_end_matches('.').to_ascii_lowercase()))
}

/// Text of `pnputil /enum-devices ... /ids`: instance ids of devices that list `hardware_id` among their ids. The
/// instance id is the value on the first line of each block.
pub fn device_instances(enum_devices: &str, hardware_id: &str) -> Vec<String> {
    let mut out = Vec::new();
    for block in enum_devices.replace("\r\n", "\n").split("\n\n") {
        if !block.to_ascii_lowercase().contains(&hardware_id.to_ascii_lowercase()) { continue; }
        if let Some(id) = block.lines().find_map(|l| l.split_once(':').map(|(_, v)| v.trim().to_string())).filter(|v| !v.is_empty()) { out.push(id); }
    }
    out
}

/// Whether test signing is on (`SystemCodeIntegrityInformation`), None when it cannot be read.
pub fn test_signing_on() -> Option<bool> {
    #[repr(C)]
    struct CodeIntegrity { length: u32, options: u32 }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut std::ffi::c_void, len: u32, ret: *mut u32) -> i32;
    }
    let mut ci = CodeIntegrity { length: 8, options: 0 };
    let mut ret = 0u32;
    let st = unsafe { NtQuerySystemInformation(103, &mut ci as *mut _ as *mut _, 8, &mut ret) };
    (st >= 0).then_some(ci.options & 0x2 != 0)
}

/// Reads the signature of a catalog (`.cat`) file.
pub fn signature_of(cat: &std::path::Path) -> (Signature, String) {
    use windows_sys::Win32::Security::Cryptography::*;
    let w = crate::sys::wide_path(cat);
    // A catalog is a PKCS#7 signed message: asked for as that, the store holds the signer's certificates (asked for as
    // anything, it comes back as a certificate trust list with an empty store).
    let query = |content: u32| -> HCERTSTORE {
        let mut store: HCERTSTORE = std::ptr::null_mut();
        let ok = unsafe {
            CryptQueryObject(CERT_QUERY_OBJECT_FILE, w.as_ptr() as *const _, content, CERT_QUERY_FORMAT_FLAG_ALL, 0,
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut store, std::ptr::null_mut(), std::ptr::null_mut())
        };
        if ok == 0 { std::ptr::null_mut() } else { store }
    };
    let mut store = query(CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED | CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED);
    if store.is_null() { store = query(CERT_QUERY_CONTENT_FLAG_ALL); }
    if store.is_null() { return (Signature::Unsigned, format!("CryptQueryObject failed (error {}) for {}", unsafe { windows_sys::Win32::Foundation::GetLastError() }, cat.display())); }
    let name = |c: *const CERT_CONTEXT, flags: u32| -> String {
        let mut buf = vec![0u16; 256];
        let n = unsafe { CertGetNameStringW(c, CERT_NAME_SIMPLE_DISPLAY_TYPE, flags, std::ptr::null(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        String::from_utf16_lossy(&buf[..n.saturating_sub(1).min(buf.len())])
    };
    let mut subjects = Vec::new();
    unsafe {
        let mut c = CertEnumCertificatesInStore(store, std::ptr::null());
        while !c.is_null() {
            subjects.push((name(c, 0), name(c, CERT_NAME_ISSUER_FLAG)));
            c = CertEnumCertificatesInStore(store, c);
        }
        CertCloseStore(store, 0);
    }
    (classify(&subjects), format!("certificates: {subjects:?}"))
}

/// From the (subject, issuer) names of the certificates in the signature.
pub fn classify(certs: &[(String, String)]) -> Signature {
    if certs.is_empty() { return Signature::Unsigned; }
    if certs.iter().any(|(s, i)| s.contains("Microsoft") || i.contains("Microsoft")) { return Signature::Microsoft; }
    Signature::Other(certs[0].0.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRIVERS: &str = "Microsoft PnP Utility\r\n\r\nPublished Name:     oem115.inf\r\nOriginal Name:      panelin5kidd.inf\r\nProvider Name:      Panelin5K\r\nSigner Name:        Panelin5K Test Driver\r\n\r\nPublished Name:     oem9.inf\r\nOriginal Name:      other.inf\r\n\r\nPublished Name:     oem116.inf\r\nOriginal Name:      Panelin5KIdd.inf\r\n";

    #[test]
    fn finds_the_published_names_of_our_package() {
        assert_eq!(published_names(DRIVERS, "panelin5kidd.inf"), ["oem115.inf", "oem116.inf"]);
        assert!(published_names("", "panelin5kidd.inf").is_empty());
        // another language: the labels differ, the values do not
        let de = "Veröffentlichter Name:  oem7.inf\nOriginalname:  panelin5kidd.inf\n";
        assert_eq!(published_names(de, "panelin5kidd.inf"), ["oem7.inf"]);
    }

    #[test]
    fn oem_names() {
        assert!(is_oem_inf("oem0.inf") && is_oem_inf("OEM115.INF"));
        assert!(!is_oem_inf("panelin5kidd.inf") && !is_oem_inf("oem.inf") && !is_oem_inf("oemx.inf"));
        assert_eq!(first_published("Driver package added successfully.\nPublished Name:         oem42.inf\nTotal: 1").as_deref(), Some("oem42.inf"));
        assert_eq!(first_published("nothing"), None);
    }

    #[test]
    fn device_instances_by_hardware_id() {
        let t = "Instance ID:  SWD\\Panelin5K\\1\nDevice Description:  Panelin5K\nHardware IDs:  Panelin5KIdd\n\nInstance ID:  ROOT\\X\\0\nHardware IDs:  Other\n";
        assert_eq!(device_instances(t, "Panelin5KIdd"), ["SWD\\Panelin5K\\1"]);
    }

    #[test]
    fn signature_classes() {
        assert_eq!(classify(&[]), Signature::Unsigned);
        let ms = ("Microsoft Windows Hardware Compatibility Publisher".to_string(), "Microsoft Windows Third Party Component CA 2014".to_string());
        assert_eq!(classify(&[ms]), Signature::Microsoft);
        let own = ("Panelin5K Test Driver".to_string(), "Panelin5K Test Driver".to_string());
        assert_eq!(classify(&[own]), Signature::Other("Panelin5K Test Driver".into()));
    }

    #[test]
    fn decisions_never_ask_for_test_signing() {
        let own = Signature::Other("Panelin5K Test Driver".into());
        assert_eq!(decide(&Signature::Microsoft, Some(false)), Decision::Install);
        assert_eq!(decide(&own, Some(true)), Decision::Install);
        for ts in [Some(false), None] {
            match decide(&own, ts) { Decision::Skip(m) => assert!(m.contains("BUILDING.md") && m.contains("test-signing") && m.contains("never turns that on"), "{m}"), d => panic!("{d:?}") }
        }
        match decide(&Signature::Unsigned, Some(true)) { Decision::Skip(m) => assert!(m.contains("not signed")), d => panic!("{d:?}") }
    }
}
