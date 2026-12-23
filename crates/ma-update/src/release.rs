//! The GitHub release the updater reads: `GET /repos/<repo>/releases/latest` -> a Release with the assets it needs, and the rules for which URLs may be fetched.
use crate::version::Version;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    /// the API's own `sha256:<hex>` (second source of the same hash), when it gives one
    pub digest: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub assets: Vec<Asset>,
}

/// The release the API describes. Err(why) when it is not a stable, strictly numeric release (draft, prerelease, a tag that is not `vX.Y.Z`).
pub fn parse_release(body: &str) -> Result<Release, String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("not JSON: {e}"))?;
    let tag = v["tag_name"].as_str().ok_or("no tag_name")?;
    let version = Version::parse_tag(tag).ok_or_else(|| format!("tag {tag:?} is not vMAJOR.MINOR.PATCH"))?;
    if v["draft"].as_bool() != Some(false) || v["prerelease"].as_bool() != Some(false) {
        return Err(format!("{tag} is a draft or a prerelease"));
    }
    let assets = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(Asset {
                        name: x["name"].as_str()?.to_string(),
                        size: x["size"].as_u64().unwrap_or(0),
                        digest: x["digest"].as_str().map(String::from),
                        url: x["browser_download_url"].as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release { tag: tag.to_string(), version, assets })
}

/// `master-agent-v<ver>-<target>` (the stem of the tarball and of its one directory).
pub fn asset_stem(version: &Version, target: &str) -> String {
    format!("master-agent-v{version}-{target}")
}

impl Release {
    /// (tarball, checksum file) for `target`, when both exist.
    pub fn assets_for(&self, target: &str) -> Option<(&Asset, &Asset)> {
        let stem = asset_stem(&self.version, target);
        let tar = self.assets.iter().find(|a| a.name == format!("{stem}.tar.gz"))?;
        let sum = self.assets.iter().find(|a| a.name == format!("{stem}.tar.gz.sha256"))?;
        Some((tar, sum))
    }

    /// The maintainer's signature of the tarball for `target`, `<tarball>.minisig`.
    pub fn signature_for(&self, target: &str) -> Option<&Asset> {
        let name = format!("{}.tar.gz.minisig", asset_stem(&self.version, target));
        self.assets.iter().find(|a| a.name == name)
    }
}

/// May this URL be fetched? https on github.com, api.github.com or *.githubusercontent.com. `loopback`: also http://127.0.0.1 / localhost (tests only).
pub fn url_allowed(url: &str, loopback: bool) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') || authority.is_empty() {
        return false; // userinfo tricks: https://github.com@evil/
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) && !p.is_empty() => (h, Some(p)),
        _ => (authority, None),
    };
    let host = host.to_ascii_lowercase();
    match scheme {
        "https" => port.map_or(true, |p| p == "443") && (host == "github.com" || host == "api.github.com" || host.strip_suffix(".githubusercontent.com").map_or(false, |p| !p.is_empty() && !p.starts_with('.') && !p.ends_with('.') && !p.contains(".."))),
        "http" => loopback && port.is_some() && (host == "127.0.0.1" || host == "localhost"),
        _ => false,
    }
}

/// `MASTER_AGENT_UPDATE_API`: only a loopback http base is honoured (anything else is ignored).
pub fn loopback_base(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('/');
    url_allowed(&format!("{s}/"), true).then(|| s.to_string()).filter(|s| s.starts_with("http://"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_github_hosts_over_https_may_be_fetched() {
        for ok in ["https://github.com/a/b/releases/download/v1/x.tar.gz", "https://api.github.com/repos/a/b/releases/latest", "https://objects.githubusercontent.com/x?y=1", "https://release-assets.githubusercontent.com/z", "https://GitHub.com/x", "https://github.com:443/x"] {
            assert!(url_allowed(ok, false), "{ok}");
        }
        for bad in [
            "http://github.com/x", "https://github.com.evil.com/x", "https://evil.com/github.com", "https://github.com@evil.com/x", "https://evilgithub.com/x", "https://githubusercontent.com/x", "https://.githubusercontent.com/x", "https://x..githubusercontent.com/x",
            "https://github.com:8443/x", "ftp://github.com/x", "file:///etc/passwd", "github.com/x", "https:///x", "https://notgithubusercontent.com/x", "http://127.0.0.1:80/x",
        ] {
            assert!(!url_allowed(bad, false), "{bad}");
        }
        assert!(url_allowed("http://127.0.0.1:8123/x", true) && url_allowed("http://localhost:9/x", true));
        assert!(!url_allowed("http://127.0.0.1/x", true), "a port is required");
        assert!(!url_allowed("http://evil.com:80/x", true) && !url_allowed("http://127.0.0.1.evil.com:80/x", true));
        assert_eq!(loopback_base("http://127.0.0.1:5000/"), Some("http://127.0.0.1:5000".into()));
        assert_eq!(loopback_base("https://api.github.com"), None);
        assert_eq!(loopback_base("http://evil.com:5000"), None);
    }

    #[test]
    fn a_release_is_stable_numeric_and_names_its_assets() {
        let body = |tag: &str, draft: bool, pre: bool| {
            serde_json::json!({"tag_name": tag, "draft": draft, "prerelease": pre, "assets": [
                {"name": "master-agent-v0.2.0-aarch64-apple-darwin.tar.gz", "size": 10, "digest": "sha256:ab", "browser_download_url": "https://github.com/x/a.tar.gz"},
                {"name": "master-agent-v0.2.0-aarch64-apple-darwin.tar.gz.sha256", "size": 5, "browser_download_url": "https://github.com/x/a.sha256"}]})
            .to_string()
        };
        let r = parse_release(&body("v0.2.0", false, false)).unwrap();
        let (t, s) = r.assets_for("aarch64-apple-darwin").unwrap();
        assert_eq!((t.size, t.digest.as_deref(), s.digest.clone()), (10, Some("sha256:ab"), None));
        assert!(r.assets_for("x86_64-apple-darwin").is_none());
        for bad in [body("v0.2.0", true, false), body("v0.2.0", false, true), body("v0.2.0-rc1", false, false), body("latest", false, false), "[]".into(), "nope".into()] {
            assert!(parse_release(&bad).is_err(), "{bad}");
        }
    }
}
