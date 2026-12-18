//! Versions the updater understands: `vMAJOR.MINOR.PATCH`, digits only. Anything else (`-rc1`, four parts, `latest`, `v1`) is not a release to install.
use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    /// "1.2.3" (the running binary's own version).
    pub fn parse(s: &str) -> Option<Version> {
        let mut it = s.split('.');
        let mut part = || {
            let p = it.next()?;
            (!p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit())).then(|| p.parse::<u64>().ok()).flatten()
        };
        let v = Version(part()?, part()?, part()?);
        it.next().is_none().then_some(v)
    }

    /// "v1.2.3" (a release tag).
    pub fn parse_tag(tag: &str) -> Option<Version> {
        Version::parse(tag.strip_prefix('v')?)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Version) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Version) -> Ordering {
        (self.0, self.1, self.2).cmp(&(o.0, o.1, o.2))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_order_not_text_order() {
        let v = |s: &str| Version::parse_tag(s).unwrap();
        assert!(v("v0.10.0") > v("v0.9.0"), "0.10.0 is newer than 0.9.0");
        assert!(v("v1.0.0") > v("v0.99.99"));
        assert!(v("v0.1.1") > v("v0.1.0"));
        assert_eq!(v("v0.1.0"), v("v0.1.0"));
        assert_eq!(v("v12.0.3").to_string(), "12.0.3");
    }

    #[test]
    fn garbage_is_not_a_release() {
        for t in ["", "v", "latest", "v1", "v1.2", "v1.2.3.4", "v1.2.3-rc1", "v1.2.3+x", "1.2.3", "V1.2.3", "v1.2.x", "v-1.2.3", "v1..3", "v1.2.3 ", " v1.2.3", "v01.2.3x", "v99999999999.0.0"] {
            assert!(Version::parse_tag(t).is_none(), "{t:?} must not parse");
        }
        assert!(Version::parse("0.1.0").is_some() && Version::parse("0.1.0-dev").is_none() && Version::parse("v0.1.0").is_none());
    }
}
