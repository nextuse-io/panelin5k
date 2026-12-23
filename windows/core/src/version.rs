// SPDX-License-Identifier: GPL-3.0-only
//! Version numbers (`1.2.3`, `v1.2.3-rc1`) and their order. Used by the app's update check and by the setup program
//! (an older setup must not overwrite a newer install).
use std::cmp::Ordering;

/// `(numbers, pre-release)`: `v1.2.3-rc1+build` gives `([1, 2, 3], Some("rc1"))`. None when there is no number.
pub fn parse(s: &str) -> Option<(Vec<u64>, Option<String>)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let s = s.split('+').next().unwrap_or("");
    let (num, pre) = match s.split_once('-') { Some((n, p)) => (n, Some(p.to_string())), None => (s, None) };
    let nums: Option<Vec<u64>> = num.split('.').map(|p| p.parse::<u64>().ok()).collect();
    let nums = nums?;
    if nums.is_empty() { None } else { Some((nums, pre.filter(|p| !p.is_empty()))) }
}

/// Order of two versions; None when one of them is not a version. A pre-release is older than its release.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (na, pa) = parse(a)?;
    let (nb, pb) = parse(b)?;
    for i in 0..na.len().max(nb.len()) {
        let o = na.get(i).unwrap_or(&0).cmp(nb.get(i).unwrap_or(&0));
        if o != Ordering::Equal { return Some(o); }
    }
    Some(match (pa, pb) {
        (None, None) => Ordering::Equal,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(x), Some(y)) => x.cmp(&y),
    })
}

/// Whether `candidate` is a newer version than `current` (false when either is not a version).
pub fn is_newer(candidate: &str, current: &str) -> bool { compare(candidate, current) == Some(Ordering::Greater) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tags_and_plain_versions() {
        assert_eq!(parse("v1.2.3"), Some((vec![1, 2, 3], None)));
        assert_eq!(parse("0.10"), Some((vec![0, 10], None)));
        assert_eq!(parse("1.0.0-rc1+abc"), Some((vec![1, 0, 0], Some("rc1".into()))));
        assert_eq!(parse("nightly"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("1.x"), None);
    }

    #[test]
    fn numbers_compare_as_numbers() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0", "0.99.99"));
        assert!(!is_newer("1.0.0", "1.0"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("0.1.0", "0.1.1"));
        assert_eq!(compare("v2.0.0", "2"), Some(Ordering::Equal));
    }

    #[test]
    fn a_prerelease_is_older_than_its_release() {
        assert!(is_newer("1.0.0", "1.0.0-rc2"));
        assert!(!is_newer("1.0.0-rc2", "1.0.0"));
        assert!(is_newer("1.0.0-rc2", "1.0.0-rc1"));
        assert!(is_newer("1.0.1-rc1", "1.0.0"));
    }

    #[test]
    fn garbage_is_never_newer() {
        assert!(!is_newer("latest", "1.0.0"));
        assert!(!is_newer("1.0.0", "dev"));
    }
}
