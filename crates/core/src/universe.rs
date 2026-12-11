//! The Typst Universe package index (`@preview` packages).
//!
//! The index lists every published version of every package. It is fetched
//! from `packages.typst.org`, kept in a cache file and summarised as one entry
//! per package (its latest version, plus the list of all versions).

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::str::FromStr;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use typst::syntax::package::PackageVersion;

/// Where the index is published.
pub const INDEX_URL: &str = "https://packages.typst.org/preview/index.json";
/// A cached index younger than this is used without asking the network.
pub const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Whole request, from DNS to the last byte.
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
/// The index is about 2.5 MB: anything far larger is not the index.
const MAX_INDEX_SIZE: u64 = 32 * 1024 * 1024;

/// One version of a package, as listed in the index (unused fields skipped).
#[derive(Deserialize, Debug, Clone)]
struct IndexEntry {
    name: String,
    version: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    compiler: Option<String>,
    #[serde(default)]
    template: Option<serde_json::Value>,
    #[serde(default, rename = "updatedAt")]
    updated_at: Option<i64>,
}

/// A package: its latest version and what it says about itself.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct PackageSummary {
    pub name: String,
    /// Latest version.
    pub version: String,
    /// Every version, latest first.
    pub versions: Vec<String>,
    pub description: String,
    pub authors: Vec<String>,
    pub license: Option<String>,
    pub repository: Option<String>,
    pub homepage: Option<String>,
    pub keywords: Vec<String>,
    pub categories: Vec<String>,
    /// Minimal Typst version the latest version asks for.
    pub compiler: Option<String>,
    /// Whether the package is a template (`typst init`).
    pub template: bool,
    /// Unix time of the latest version.
    pub updated_at: Option<i64>,
}

/// The index, summarised, and where it came from.
#[derive(Serialize, Debug, Clone)]
pub struct PackageIndex {
    pub packages: Vec<PackageSummary>,
    /// The network could not be reached: this is an older cached copy.
    pub stale: bool,
    /// Unix time the index was fetched.
    pub fetched_at: Option<i64>,
}

/// One summary per package from the raw index, sorted by name. A version
/// that does not parse sorts below every valid one.
pub fn summarize(raw: &[u8]) -> Result<Vec<PackageSummary>, String> {
    let entries: Vec<IndexEntry> = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    let mut by_name: BTreeMap<String, Vec<IndexEntry>> = BTreeMap::new();
    for entry in entries {
        by_name.entry(entry.name.clone()).or_default().push(entry);
    }
    Ok(by_name
        .into_values()
        .map(|mut versions| {
            versions.sort_by(|a, b| {
                let parse = |v: &str| PackageVersion::from_str(v).ok();
                parse(&b.version).cmp(&parse(&a.version))
            });
            let all = versions.iter().map(|e| e.version.clone()).collect();
            let latest = versions.swap_remove(0);
            PackageSummary {
                name: latest.name,
                version: latest.version,
                versions: all,
                description: latest.description.unwrap_or_default(),
                authors: latest.authors,
                license: latest.license,
                repository: latest.repository,
                homepage: latest.homepage,
                keywords: latest.keywords,
                categories: latest.categories,
                compiler: latest.compiler,
                template: latest.template.is_some(),
                updated_at: latest.updated_at,
            }
        })
        .collect())
}

/// Downloads the raw index.
pub fn fetch_index() -> Result<Vec<u8>, String> {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(FETCH_TIMEOUT))
            .build(),
    );
    let response = agent.get(INDEX_URL).call().map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_INDEX_SIZE + 1)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > MAX_INDEX_SIZE {
        return Err("the package index is too large".into());
    }
    Ok(raw)
}

fn unix(time: SystemTime) -> Option<i64> {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

/// The index from `cache_file` when it is younger than `max_age` (and not
/// `refresh`), else from `fetch`, written to `cache_file` for next time.
/// When `fetch` fails, an older cached copy is still returned (`stale`).
pub fn load_index(
    cache_file: &Path,
    max_age: Duration,
    refresh: bool,
    fetch: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<PackageIndex, String> {
    let cached_at = std::fs::metadata(cache_file)
        .and_then(|m| m.modified())
        .ok();
    let fresh = cached_at
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < max_age);
    if fresh
        && !refresh
        && let Ok(raw) = std::fs::read(cache_file)
        && let Ok(packages) = summarize(&raw)
    {
        return Ok(PackageIndex {
            packages,
            stale: false,
            fetched_at: cached_at.and_then(unix),
        });
    }
    match fetch().and_then(|raw| summarize(&raw).map(|p| (raw, p))) {
        Ok((raw, packages)) => {
            // A failed cache write only costs a download next time.
            let _ = crate::fs::write_atomic(cache_file, &raw);
            Ok(PackageIndex {
                packages,
                stale: false,
                fetched_at: unix(SystemTime::now()),
            })
        }
        Err(error) => {
            let cached = std::fs::read(cache_file)
                .ok()
                .and_then(|raw| summarize(&raw).ok());
            match cached {
                Some(packages) => Ok(PackageIndex {
                    packages,
                    stale: true,
                    fetched_at: cached_at.and_then(unix),
                }),
                None => Err(error),
            }
        }
    }
}

/// Versions of `name` already on this computer: downloaded to Typst's
/// package cache or installed in its data directory (`@preview` only).
pub fn local_versions(name: &str) -> Vec<String> {
    // Package names are simple identifiers: anything else is no package.
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Vec::new();
    }
    let dirs = [
        Some(typst_as_library::package_cache_dir()),
        typst_as_library::package_data_dir(),
    ];
    let mut found: Vec<String> = dirs
        .into_iter()
        .flatten()
        .filter_map(|dir| std::fs::read_dir(dir.join("preview").join(name)).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|e| e.path().join("typst.toml").is_file())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    found.sort();
    found.dedup();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = r#"[
        {"name": "cetz", "version": "0.2.10", "description": "Old", "keywords": ["draw"]},
        {"name": "cetz", "version": "0.10.0", "description": "Drawing", "keywords": ["draw", "canvas"],
         "authors": ["Someone"], "repository": "https://example.org/cetz", "updatedAt": 1700000000},
        {"name": "cetz", "version": "0.9.1"},
        {"name": "academic", "version": "1.0.0", "template": {"path": "t", "entrypoint": "main.typ"},
         "exclude": ["x"], "entrypoint": "lib.typ"}
    ]"#;

    #[test]
    fn one_summary_per_package_with_its_latest_version() {
        let packages = summarize(RAW.as_bytes()).unwrap();
        assert_eq!(
            packages.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["academic", "cetz"]
        );
        let cetz = &packages[1];
        // 0.10.0 > 0.9.1 > 0.2.10: versions compare as numbers, not text.
        assert_eq!(cetz.version, "0.10.0");
        assert_eq!(cetz.versions, ["0.10.0", "0.9.1", "0.2.10"]);
        assert_eq!(cetz.description, "Drawing");
        assert_eq!(cetz.keywords, ["draw", "canvas"]);
        assert_eq!(cetz.updated_at, Some(1700000000));
        assert!(!cetz.template);
        assert!(packages[0].template);
    }

    #[test]
    fn local_versions_rejects_paths() {
        assert!(local_versions("../..").is_empty());
        assert!(local_versions("").is_empty());
    }

    #[test]
    fn a_malformed_index_is_an_error() {
        assert!(summarize(b"{\"not\": \"a list\"}").is_err());
    }

    #[test]
    fn uses_the_fresh_cache_then_refreshes_then_falls_back_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("index.json");

        // No cache: fetched and written.
        let index = load_index(&cache, MAX_AGE, false, || Ok(RAW.into())).unwrap();
        assert_eq!(index.packages.len(), 2);
        assert!(!index.stale);
        assert!(cache.is_file());

        // Fresh cache: the network is not asked.
        let index = load_index(&cache, MAX_AGE, false, || panic!("no fetch")).unwrap();
        assert_eq!(index.packages.len(), 2);

        // Refresh asked, network down: the cached copy, marked stale.
        let index = load_index(&cache, MAX_AGE, true, || Err("offline".into())).unwrap();
        assert!(index.stale);
        assert_eq!(index.packages.len(), 2);

        // Too old: fetched again.
        let one = r#"[{"name": "solo", "version": "1.0.0"}]"#;
        let index = load_index(&cache, Duration::ZERO, false, || Ok(one.into())).unwrap();
        assert_eq!(index.packages[0].name, "solo");

        // No cache and no network: the error.
        let none = dir.path().join("none.json");
        assert_eq!(
            load_index(&none, MAX_AGE, false, || Err("offline".into())).unwrap_err(),
            "offline"
        );
    }
}
