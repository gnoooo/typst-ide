//! New version check: the latest release published on GitHub.
//!
//! Nothing is downloaded or installed: the app only says that a newer
//! version exists and links to its release page.

use std::io::Read;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// GitHub API of the latest release (drafts and pre-releases excluded).
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/gnoooo/typst-ide/releases/latest";
const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE_SIZE: u64 = 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
}

/// A newer version and the page to get it from.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
}

/// `1.10.0` (or `v1.10.0`) as numbers; `None` when it is not `x.y.z`.
fn parse(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.trim().trim_start_matches('v').split('.');
    let mut next = || parts.next()?.parse().ok();
    let triple = (next()?, next()?, next()?);
    parts.next().is_none().then_some(triple)
}

/// Whether `candidate` is a newer version than `current`.
pub fn is_newer(current: &str, candidate: &str) -> bool {
    matches!((parse(current), parse(candidate)), (Some(c), Some(n)) if n > c)
}

/// The latest release when it is newer than `current`, from the JSON of the
/// GitHub API. Only release pages on github.com are accepted as links.
pub fn newer_release(current: &str, json: &[u8]) -> Result<Option<UpdateInfo>, String> {
    let release: Release = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    if !release.html_url.starts_with("https://github.com/") {
        return Err("unexpected release page".into());
    }
    Ok(is_newer(current, &release.tag_name).then(|| UpdateInfo {
        version: release.tag_name.trim_start_matches('v').to_owned(),
        url: release.html_url,
    }))
}

/// Asks GitHub for the latest release.
pub fn fetch_latest_release() -> Result<Vec<u8>, String> {
    // The shared client (system certificates), with a short budget for this
    // small answer.
    let response = typst_ide_world::http_agent()
        .get(LATEST_RELEASE_URL)
        .config()
        .timeout_global(Some(TIMEOUT))
        .build()
        .header("User-Agent", "typst-ide")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_RESPONSE_SIZE)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_newer("1.9.0", "v1.10.0"));
        assert!(is_newer("1.10.0", "2.0.0"));
        assert!(!is_newer("1.10.0", "v1.10.0"));
        assert!(!is_newer("1.10.0", "1.9.9"));
        assert!(!is_newer("1.10.0", "1.11.0-beta"));
        assert!(!is_newer("1.10.0", "1.11"));
    }

    #[test]
    fn reads_the_release_and_checks_its_page() {
        let json = br#"{"tag_name": "v1.11.0", "html_url": "https://github.com/gnoooo/typst-ide/releases/tag/v1.11.0", "body": "x"}"#;
        assert_eq!(
            newer_release("1.10.0", json).unwrap(),
            Some(UpdateInfo {
                version: "1.11.0".into(),
                url: "https://github.com/gnoooo/typst-ide/releases/tag/v1.11.0".into(),
            })
        );
        assert_eq!(newer_release("1.11.0", json).unwrap(), None);
        let bad = br#"{"tag_name": "v9.0.0", "html_url": "https://evil.example/x"}"#;
        assert!(newer_release("1.0.0", bad).is_err());
        assert!(newer_release("1.0.0", b"not json").is_err());
    }
}
