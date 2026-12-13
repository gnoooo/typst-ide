//! The Typst Universe package index, and the completion of `@preview`
//! imports.
//!
//! The index lists every published version of every package. It is fetched
//! from `packages.typst.org`, kept in a cache file and summarised as one entry
//! per package (its latest version, plus the list of all versions).
//!
//! The completion of imports gets the packages from here: call
//! [`enable_completion`] once, or give a list of your own with
//! [`set_packages`].

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use typst::diag::EcoString;
use typst::syntax::package::{PackageSpec, PackageVersion};

/// A package that the completion of imports proposes, with its description.
pub type PackageEntry = (PackageSpec, Option<EcoString>);

/// Where the index is published.
pub const INDEX_URL: &str = "https://packages.typst.org/preview/index.json";
/// A cached index younger than this is used without asking the network.
pub const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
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
    /// Name, without namespace (`cetz`).
    pub name: String,
    /// Latest version.
    pub version: String,
    /// Every version, latest first.
    pub versions: Vec<String>,
    /// Description of the latest version (empty when it has none).
    pub description: String,
    /// Authors of the latest version.
    pub authors: Vec<String>,
    /// SPDX license expression.
    pub license: Option<String>,
    /// Source repository.
    pub repository: Option<String>,
    /// Home page.
    pub homepage: Option<String>,
    /// Keywords given by the authors.
    pub keywords: Vec<String>,
    /// Typst Universe categories.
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
    /// One entry per package, sorted by name.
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
    let response = crate::http_agent()
        .get(INDEX_URL)
        .call()
        .map_err(|e| e.to_string())?;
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
            let _ = write_atomic(cache_file, &raw);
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

// ## Completion of imports ####################################################

/// The index file of the completion (see [`enable_completion`]).
static INDEX_CACHE: OnceLock<PathBuf> = OnceLock::new();
/// When the completion last asked for a newer index.
static LAST_REQUEST: Mutex<Option<Instant>> = Mutex::new(None);
/// Fetch time of the index given to the completion, so an older one never
/// replaces it.
static PUBLISHED_AT: Mutex<Option<i64>> = Mutex::new(None);
/// The completion asks the network for a newer index at most this often
/// (offline, it would otherwise try at every keystroke).
const REQUEST_EVERY: Duration = Duration::from_secs(5 * 60);

/// Lets the completion of imports propose the `@preview` packages, with the
/// index kept in `cache_file`. That copy is read now, in the background,
/// whatever its age and without the network. A newer one is downloaded, in
/// the background too, the first time an import is completed while that
/// copy is missing or more than [`MAX_AGE`] old, at most every 5 minutes.
/// Only the first call counts.
pub fn enable_completion(cache_file: PathBuf) {
    if INDEX_CACHE.set(cache_file.clone()).is_err() {
        return;
    }
    set_request(request_index);
    std::thread::spawn(move || {
        let offline = || Err("no index on disk".to_owned());
        if let Ok(index) = load_index(&cache_file, Duration::MAX, false, offline) {
            publish(&index);
        }
    });
}

/// Downloads a newer index for the completion, in the background, unless it
/// was tried less than [`REQUEST_EVERY`] ago.
fn request_index() {
    let Some(cache) = INDEX_CACHE.get() else {
        return;
    };
    {
        let mut last = LAST_REQUEST.lock().unwrap_or_else(|p| p.into_inner());
        if last.is_some_and(|at| at.elapsed() < REQUEST_EVERY) {
            return;
        }
        *last = Some(Instant::now());
    }
    let cache = cache.clone();
    std::thread::spawn(move || {
        if let Ok(index) = load_index(&cache, MAX_AGE, false, fetch_index) {
            publish(&index);
        }
    });
}

/// Every version of every package of `index`, as the completion proposes them.
fn completion_entries(index: &PackageIndex) -> Vec<PackageEntry> {
    index
        .packages
        .iter()
        .flat_map(|package| {
            let description = (!package.description.is_empty())
                .then(|| EcoString::from(package.description.as_str()));
            package.versions.iter().filter_map(move |version| {
                let spec = PackageSpec {
                    namespace: "preview".into(),
                    name: package.name.as_str().into(),
                    version: PackageVersion::from_str(version).ok()?,
                };
                Some((spec, description.clone()))
            })
        })
        .collect()
}

/// Gives `index` to the completion of imports, unless it already has a more
/// recent one.
pub fn publish(index: &PackageIndex) {
    let mut published = PUBLISHED_AT.lock().unwrap_or_else(|p| p.into_inner());
    if published.is_some_and(|at| index.fetched_at.is_none_or(|fetched| fetched < at)) {
        return;
    }
    *published = index.fetched_at;
    let fresh = !index.stale
        && index
            .fetched_at
            .zip(unix(SystemTime::now()))
            .is_some_and(|(fetched, now)| now - fetched < MAX_AGE.as_secs() as i64);
    set_packages(completion_entries(index), fresh);
}

/// Makes temporary file names unique within the process.
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `path` through a temporary file renamed over it, so a
/// reader never sees half an index.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!("{name}.tmp-{}-{seq}", std::process::id()));
    let written = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

// ## Completion list ##########################################################

/// The packages of Typst Universe, and whether the list is recent enough.
static UNIVERSE_PACKAGES: Mutex<(Option<Arc<[PackageEntry]>>, bool)> = Mutex::new((None, false));

type UniverseRequest = Box<dyn Fn() + Send + Sync>;

static UNIVERSE_REQUEST: OnceLock<UniverseRequest> = OnceLock::new();

/// Gives the packages of Typst Universe (every version of each) to the
/// completion of `@preview` imports, of every world of the process.
/// [`enable_completion`] does it, use this one for a list of your own. `fresh` says whether the list is recent:
/// while it is not, completing an import asks for a newer one (see
/// [`set_request`]).
pub fn set_packages(packages: Vec<PackageEntry>, fresh: bool) {
    *UNIVERSE_PACKAGES.lock().unwrap_or_else(|p| p.into_inner()) = (Some(packages.into()), fresh);
}

/// Sets the function called when the completion of an import needs the
/// packages of Typst Universe and has no recent list. It runs on the thread
/// of the completion, under its lock: it must only start the work (download
/// the index, then [`set_packages`]) and return. Only the first call
/// counts.
pub fn set_request(request: impl Fn() + Send + Sync + 'static) {
    let _ = UNIVERSE_REQUEST.set(Box::new(request));
}

/// The Universe packages known so far, asking for a newer list when needed
/// and `may_ask`.
pub(crate) fn completion_packages(may_ask: bool) -> Option<Arc<[PackageEntry]>> {
    let (packages, fresh) = UNIVERSE_PACKAGES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    if !fresh
        && may_ask
        && let Some(request) = UNIVERSE_REQUEST.get()
    {
        request();
    }
    packages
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
    fn completion_gets_every_version_with_the_description() {
        let index = PackageIndex {
            packages: summarize(RAW.as_bytes()).unwrap(),
            stale: false,
            fetched_at: Some(0),
        };
        let entries: Vec<(String, Option<String>)> = completion_entries(&index)
            .into_iter()
            .map(|(spec, description)| (spec.to_string(), description.map(Into::into)))
            .collect();
        assert_eq!(
            entries,
            [
                ("@preview/academic:1.0.0".to_owned(), None),
                (
                    "@preview/cetz:0.10.0".to_owned(),
                    Some("Drawing".to_owned())
                ),
                ("@preview/cetz:0.9.1".to_owned(), Some("Drawing".to_owned())),
                (
                    "@preview/cetz:0.2.10".to_owned(),
                    Some("Drawing".to_owned())
                ),
            ]
        );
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
