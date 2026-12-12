//! The Typst [`World`](typst::World) of Typst IDE.
//!
//! A [`ProjectWorld`] compiles one project folder and stays alive between
//! compilations, so that comemo can reuse its work at every keystroke:
//!
//! - the main file, and the other file shown in the editor, come from the
//!   editor's unsaved content ([`ProjectWorld::set_main`],
//!   [`ProjectWorld::set_overlay`]),
//! - every other project file is read from disk, cached, and checked against
//!   the disk once per compilation ([`ProjectWorld::begin_compile`]),
//! - packages are found where the Typst CLI puts them, and `@preview` ones are
//!   downloaded from Typst Universe ([`set_download_observer`] reports it),
//! - fonts are the embedded and system ones, plus the project's own font files
//!   ([`ProjectWorld::load_project_fonts`]).
//!
//! It started from tfachmann's `typst-as-library` example (Apache-2.0, see
//! `LICENSE`).

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use typst::diag::{EcoString, FileError, FileResult, PackageError, PackageResult, eco_format};
use typst::foundations::{Bytes, Datetime};
use typst::syntax::package::{PackageSpec, PackageVersion};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath};
use typst::text::{Font, FontBook, FontInfo};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt};
use typst_kit::fonts::{FontPath, FontStore};

/// Cached font search result, computed once at first compilation, reused afterwards.
/// On Linux with many system fonts, this scan can take hundreds of milliseconds.
static FONT_STORE: OnceLock<Arc<FontStore>> = OnceLock::new();

fn get_fonts() -> Arc<FontStore> {
    FONT_STORE
        .get_or_init(|| {
            let mut store = FontStore::new();
            store.extend(typst_kit::fonts::embedded());
            store.extend(typst_kit::fonts::system());
            Arc::new(store)
        })
        .clone()
}

/// Name lookup, and then the connection with its TLS handshake: a server that
/// cannot be reached fails fast.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// From the request sent to the response headers.
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

/// The response body. Long enough for a large package on a slow connection,
/// whose progress the interface shows, but bounded: a stalled download blocks
/// the compilation that needs the package, and with it the preview.
pub const BODY_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The HTTP client of Typst IDE (packages, their index, the update check).
///
/// Each step has its own time limit (see [`CONNECT_TIMEOUT`],
/// [`RESPONSE_TIMEOUT`], [`BODY_TIMEOUT`]) instead of one budget for the whole
/// request, which a large download on a slow connection could never meet.
/// Certificates are checked by the system, like the Typst CLI does, so a
/// network whose proxy has its own certificate authority (in companies,
/// schools) works as it does for the browser. Proxies are read from the usual
/// environment variables (`HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`).
pub fn http_agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig};
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_resolve(Some(CONNECT_TIMEOUT))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(RESPONSE_TIMEOUT))
            .timeout_recv_body(Some(BODY_TIMEOUT))
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build(),
    )
}

/// A failed download is not tried again for this long. Every compilation
/// (every keystroke) would otherwise ask the network again and wait for it,
/// for a version that does not exist or a connection that times out.
pub const RETRY_FAILED_AFTER: Duration = Duration::from_secs(60);

/// Downloads that failed lately, and how.
static FAILED_DOWNLOADS: LazyLock<Mutex<HashMap<PackageSpec, (Instant, PackageError)>>> =
    LazyLock::new(Default::default);

/// How the download of `package` failed less than [`RETRY_FAILED_AFTER`]
/// before `now`, if it did.
fn recent_failure(package: &PackageSpec, now: Instant) -> Option<PackageError> {
    let failures = FAILED_DOWNLOADS.lock().unwrap_or_else(|p| p.into_inner());
    failures
        .get(package)
        .filter(|(at, _)| now.saturating_duration_since(*at) < RETRY_FAILED_AFTER)
        .map(|(_, error)| error.clone())
}

/// Remembers how the download of `package` ended at `now`.
fn remember_download<T>(package: &PackageSpec, result: &PackageResult<T>, now: Instant) {
    let mut failures = FAILED_DOWNLOADS.lock().unwrap_or_else(|p| p.into_inner());
    match result {
        Ok(_) => failures.remove(package),
        Err(error) => failures.insert(package.clone(), (now, error.clone())),
    };
}

/// Maximum size of a downloaded compressed package archive (50 MB).
const MAX_COMPRESSED_ARCHIVE_SIZE: usize = 50 * 1024 * 1024;

/// Maximum size of a decompressed package archive (200 MB), guarding against
/// gzip bombs before extracting to disk.
const MAX_DECOMPRESSED_ARCHIVE_SIZE: usize = 200 * 1024 * 1024;

/// The namespace served by Typst Universe, the only one that can be downloaded.
/// Every other namespace (notably `local`) has to be installed on disk.
const PREVIEW_NAMESPACE: &str = "preview";

/// Serializes package downloads across the whole process, so that concurrent
/// compilations don't download and unpack the same package twice.
///
/// Held only inside `download_package`, i.e. only for the network round-trip
/// and the extraction, never during compilation. A poisoned lock (a panicking
/// download) is recovered instead of being propagated to unrelated threads.
static PACKAGE_DOWNLOAD_LOCK: Mutex<()> = Mutex::new(());

/// Sequence number that makes temporary package directories unique within a
/// process (combined with the process id, see [`TempPackageDir`]).
static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Step of a package download from Typst Universe, reported to the observer
/// set with [`set_download_observer`]. `package` reads `@preview/name:version`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadEvent {
    /// The download starts (the package is not on disk yet).
    Started { package: String },
    /// `received` compressed bytes arrived, out of `total` when the server
    /// gave a length. Sent at most every [`PROGRESS_STEP`] bytes.
    Progress {
        package: String,
        received: u64,
        total: Option<u64>,
    },
    /// The download ended, installed (`ok`) or failed.
    Finished { package: String, ok: bool },
}

type DownloadObserver = Box<dyn Fn(&DownloadEvent) + Send + Sync>;

static DOWNLOAD_OBSERVER: OnceLock<DownloadObserver> = OnceLock::new();

/// Sets the function told about every package download of the process, so
/// that an interface can show it: a first download blocks the compilation
/// for as long as it takes (up to [`BODY_TIMEOUT`] once started). Only the first
/// call counts. The observer runs on the compiling thread and must be quick.
pub fn set_download_observer(observer: impl Fn(&DownloadEvent) + Send + Sync + 'static) {
    let _ = DOWNLOAD_OBSERVER.set(Box::new(observer));
}

fn report(event: DownloadEvent) {
    if let Some(observer) = DOWNLOAD_OBSERVER.get() {
        observer(&event);
    }
}

/// A progress event is sent each time this many more bytes arrived.
pub const PROGRESS_STEP: u64 = 64 * 1024;

/// Wraps the response body to report the bytes read through `on_progress`,
/// every [`PROGRESS_STEP`] bytes and once at the end.
struct ProgressReader<R, F> {
    inner: R,
    received: u64,
    reported: u64,
    on_progress: F,
}

impl<R: Read, F: FnMut(u64)> ProgressReader<R, F> {
    fn new(inner: R, on_progress: F) -> Self {
        Self {
            inner,
            received: 0,
            reported: 0,
            on_progress,
        }
    }
}

impl<R: Read, F: FnMut(u64)> Read for ProgressReader<R, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.received += read as u64;
        let ended = read == 0 && self.received > self.reported;
        if ended || self.received - self.reported >= PROGRESS_STEP {
            self.reported = self.received;
            (self.on_progress)(self.received);
        }
        Ok(read)
    }
}

/// Sends [`DownloadEvent::Finished`] when dropped, so that every way out of
/// a download (an error returned with `?` included) ends it for the observer.
struct DownloadReport {
    package: String,
    ok: bool,
}

impl DownloadReport {
    fn start(package: String) -> Self {
        report(DownloadEvent::Started {
            package: package.clone(),
        });
        Self { package, ok: false }
    }
}

impl Drop for DownloadReport {
    fn drop(&mut self) {
        report(DownloadEvent::Finished {
            package: std::mem::take(&mut self.package),
            ok: self.ok,
        });
    }
}

/// Typst's standard package cache directory (`~/.cache/typst/packages` on
/// Linux), shared with the Typst CLI and `typst-kit`, so already downloaded
/// packages are reused instead of being fetched again.
///
/// Flatpak apps get their cache root from `$CACHE_DIRECTORY`; elsewhere the
/// user's own cache is preferred over the world-writable temp directory.
pub fn package_cache_dir() -> PathBuf {
    std::env::var_os("CACHE_DIRECTORY")
        .map(PathBuf::from)
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("typst")
        .join("packages")
}

/// Typst's standard package data directory (`~/.local/share/typst/packages` on
/// Linux), where manually installed packages (including `@local/...`) live.
pub fn package_data_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join("typst").join("packages"))
}

/// A package that the completion of imports proposes, with its description.
pub type PackageEntry = (PackageSpec, Option<EcoString>);

/// The packages of Typst Universe, and whether the list is recent enough.
static UNIVERSE_PACKAGES: Mutex<(Option<Arc<[PackageEntry]>>, bool)> = Mutex::new((None, false));

type UniverseRequest = Box<dyn Fn() + Send + Sync>;

static UNIVERSE_REQUEST: OnceLock<UniverseRequest> = OnceLock::new();

/// Gives the packages of Typst Universe (every version of each) to the
/// completion of `@preview` imports. `fresh` says whether the list is recent:
/// while it is not, completing an import asks for a newer one (see
/// [`set_universe_request`]).
pub fn set_universe_packages(packages: Vec<PackageEntry>, fresh: bool) {
    *UNIVERSE_PACKAGES.lock().unwrap_or_else(|p| p.into_inner()) = (Some(packages.into()), fresh);
}

/// Sets the function called when the completion of an import needs the
/// packages of Typst Universe and has no recent list. It runs on the thread
/// of the completion, under its lock: it must only start the work (download
/// the index, then [`set_universe_packages`]) and return. Only the first call
/// counts.
pub fn set_universe_request(request: impl Fn() + Send + Sync + 'static) {
    let _ = UNIVERSE_REQUEST.set(Box::new(request));
}

/// The Universe packages known so far, asking for a newer list when needed.
fn universe_packages() -> Option<Arc<[PackageEntry]>> {
    let (packages, fresh) = UNIVERSE_PACKAGES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    if !fresh && let Some(request) = UNIVERSE_REQUEST.get() {
        request();
    }
    packages
}

/// Packages installed in `dir` (`namespace/name/version`), for which `valid`
/// holds.
fn packages_in(dir: &Path, valid: fn(&Path) -> bool) -> Vec<PackageSpec> {
    let read = |dir: &Path| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| {
                let name = entry.file_name().to_str()?.to_owned();
                (!name.starts_with('.')).then(|| (name, entry.path()))
            })
            .collect::<Vec<_>>()
    };
    let mut found = Vec::new();
    for (namespace, namespace_dir) in read(dir) {
        for (name, name_dir) in read(&namespace_dir) {
            for (version, version_dir) in read(&name_dir) {
                if let Ok(version) = version.parse::<PackageVersion>()
                    && valid(&version_dir)
                {
                    found.push(PackageSpec {
                        namespace: namespace.as_str().into(),
                        name: name.as_str().into(),
                        version,
                    });
                }
            }
        }
    }
    found
}

/// The world of one project folder, kept between compilations (see the
/// crate documentation).
pub struct ProjectWorld {
    /// Root path to which files will be resolved.
    root: PathBuf,

    /// The content of a source.
    source: Source,

    /// Another project file open in the editor, served from its unsaved
    /// editor content instead of the disk (see [`Self::set_overlay`]).
    overlay: Option<Source>,

    /// The standard library.
    library: LazyHash<Library>,

    /// System and embedded fonts, plus the fonts of the project folder.
    fonts: Fonts,

    /// Map of all known files.
    files: Arc<Mutex<HashMap<FileId, FileEntry>>>,

    /// Package cache directory in Typst's standard layout (e.g.
    /// `~/.cache/typst/packages`), where packages are downloaded to.
    package_cache: PathBuf,

    /// Package data directory in Typst's standard layout (e.g.
    /// `~/.local/share/typst/packages`), where manually installed packages
    /// (including `@local/...`) live. `None` if the platform has no data dir.
    package_data: Option<PathBuf>,

    /// http agent to download packages.
    http: ureq::Agent,

    /// Where packages are downloaded from (a local server in tests).
    registry: String,

    /// Time of the current compilation, with the local UTC offset, so that
    /// `datetime.today()` is the user's date and not the UTC one.
    now: chrono::DateTime<chrono::FixedOffset>,

    /// Compilation generation, bumped by [`Self::begin_compile`] (and thus by
    /// [`Self::reset_source`]) before every compilation. A cached file is
    /// checked against the disk at most once per generation: comemo queries
    /// `file()`/`source()` many times during one compilation, and each query
    /// used to `stat` + open + read the file.
    generation: u64,

    /// Number of real compilations, counted by [`Self::evict_unused_files`].
    /// Unlike `generation`, completion and hover requests do not bump it.
    compiles: u64,

    /// Packages the completion of imports proposes, gathered at the first
    /// request of a compilation (see `IdeWorld::packages`).
    packages: OnceLock<Vec<PackageEntry>>,

    /// Number of `resolve_path` calls, to check that the cache spares them.
    #[cfg(test)]
    resolve_calls: AtomicU64,
}

impl ProjectWorld {
    /// A world for the project folder `root`, whose main file holds `source`
    /// until [`Self::set_main`] names it.
    pub fn new(root: impl Into<PathBuf>, source: impl Into<String>) -> Self {
        let root = root.into();
        let font_store = get_fonts();

        Self {
            library: LazyHash::new(Library::default()),
            root,
            fonts: Fonts::new(font_store),
            source: Source::detached(source.into()),
            overlay: None,
            now: local_now(),
            package_cache: package_cache_dir(),
            package_data: package_data_dir(),
            http: http_agent(),
            registry: "https://packages.typst.org".into(),
            files: Arc::new(Mutex::new(HashMap::new())),
            generation: 0,
            compiles: 0,
            packages: OnceLock::new(),
            #[cfg(test)]
            resolve_calls: AtomicU64::new(0),
        }
    }

    /// Starts a new compilation: cached files will be checked against the disk
    /// again (once each) the next time Typst asks for them.
    pub fn begin_compile(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.packages = OnceLock::new();
        if self.fonts.project_dirty {
            self.fonts.load_project(&self.root);
        }
    }

    /// Call after each compilation of the document (not after a completion or
    /// a tooltip, which also load the sources): drops the cached files none
    /// of the last `MAX_UNUSED_COMPILES` compilations asked for, e.g. an
    /// image removed from the document, so the cache does not grow for as
    /// long as the project stays open.
    ///
    /// A file the document still uses is asked for by every compilation (comemo
    /// checks its memoized results against the world), so it keeps its entry.
    pub fn evict_unused_files(&mut self) {
        self.compiles += 1;
        let compiles = self.compiles;
        self.files
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            // `used` is the number of the last compilation that asked for
            // the file: the ones after it did not.
            .retain(|_, entry| compiles - entry.used - 1 <= MAX_UNUSED_COMPILES);
    }

    /// Makes the font files of the project folder (`.ttf`, `.otf`, `.ttc`,
    /// `.otc`, see `scan_project_fonts`) available to the document, before
    /// the system fonts. They are scanned at the next compilation, and again
    /// after [`Self::reset_files`] or a [`Self::reset_file`] of a font file.
    pub fn load_project_fonts(&mut self) {
        self.fonts.project_enabled = true;
        self.fonts.project_dirty = true;
    }

    /// Replaces the main source content, keeping all other state (file cache, fonts, etc.).
    ///
    /// Uses `Source::replace` to update the text **in-place**, preserving the `FileId`.
    /// This is critical for comemo: because the `FileId` stays stable, comemo can detect
    /// which parts of the document actually changed and reuse memoized layout/eval results
    /// for the unchanged parts. Creating a new `Source::detached()` would assign a fresh
    /// random `FileId` every call, breaking comemo's ability to do incremental work.
    pub fn reset_source(&mut self, content: &str) {
        self.source.replace(content);
        self.now = local_now();
        self.begin_compile();
    }

    /// Replaces the main source, making `path` (project-relative, e.g.
    /// `chapters/main.typ`) the main file. Keeps the `FileId` (and thus
    /// comemo's memoization) when the main file did not change.
    /// Relative paths in the main file are resolved from its directory.
    pub fn set_main(&mut self, path: &str, content: &str) -> FileResult<()> {
        let id = project_file_id(path)?;
        if id == self.source.id() {
            self.source.replace(content);
        } else {
            self.source = Source::new(id, content.to_owned());
        }
        self.now = local_now();
        self.begin_compile();
        Ok(())
    }

    /// Serves the project file `path` from `content` (the unsaved editor
    /// buffer) instead of the disk, or stops doing so with `None`. Only one
    /// file is overlaid at a time: the other files are saved before the editor
    /// switches away from them. The overlay of the main file is ignored (the
    /// main source already is the editor content).
    pub fn set_overlay(&mut self, overlay: Option<(&str, &str)>) -> FileResult<()> {
        let Some((path, content)) = overlay else {
            self.overlay = None;
            return Ok(());
        };
        let id = project_file_id(path)?;
        if id == self.source.id() {
            self.overlay = None;
            return Ok(());
        }
        match &mut self.overlay {
            // Same file: update in place so the `FileId` and comemo stay warm.
            Some(source) if source.id() == id => {
                source.replace(content);
            }
            slot => *slot = Some(Source::new(id, content.to_owned())),
        }
        Ok(())
    }

    /// Resets the file cache (imported files).
    /// Call this when the project root changes or when files on disk may have changed.
    pub fn reset_files(&mut self) {
        *self.files.lock().unwrap_or_else(|p| p.into_inner()) = HashMap::new();
        self.fonts.project_dirty = self.fonts.project_enabled;
    }

    /// Removes a single project file from the cache so the next access re-reads
    /// it from disk. Paths outside the project root are ignored.
    pub fn reset_file(&mut self, path: &Path) {
        if is_font_file(path) {
            self.fonts.project_dirty = self.fonts.project_enabled;
        }
        let Ok(vpath) = VirtualPath::virtualize(&self.root, path) else {
            return;
        };
        let id = RootedPath::new(typst::syntax::VirtualRoot::Project, vpath).intern();
        self.files
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
    }
}

/// `FileId` of a project file from its project-relative path (`a/b.typ`, a
/// leading `/` is accepted). Paths escaping the project root are rejected.
pub fn project_file_id(path: &str) -> FileResult<FileId> {
    let vpath = VirtualPath::new(path).map_err(|_| FileError::AccessDenied)?;
    Ok(RootedPath::new(typst::syntax::VirtualRoot::Project, vpath).intern())
}

/// Project-relative path of a project file (`None` for package files).
pub fn project_path_of(id: FileId) -> Option<String> {
    match id.root() {
        typst::syntax::VirtualRoot::Project => Some(id.vpath().get_without_slash().to_owned()),
        typst::syntax::VirtualRoot::Package(_) => None,
    }
}

/// A File that will be stored in the HashMap.
#[derive(Clone, Debug)]
struct FileEntry {
    bytes: Bytes,
    /// Parsed source, kept across compilations so an unchanged imported or
    /// included `.typ` file is not re-parsed (and re-hashed) on every keystroke.
    source: Option<Source>,
    /// The bytes were re-read from disk since `source` was parsed: the next
    /// `source()` call updates it in place with `Source::replace`, which
    /// reparses incrementally and keeps the `FileId` stable for comemo.
    source_stale: bool,
    /// `(len, mtime, edge sample hash)` of the file when it was read from disk.
    /// Used to detect files modified externally (scripts, other editors) while
    /// they are cached, so the persistent world never serves stale content.
    /// The sample hash matters on filesystems with coarse mtime resolution,
    /// where a same-length rewrite can keep `(len, mtime)` identical.
    fingerprint: Option<(u64, Option<SystemTime>, u64)>,
    /// Generation in which the entry was last validated against the disk.
    checked: u64,
    /// Value of `ProjectWorld::compiles` when the entry was last asked for.
    used: u64,
}

/// A cached file unused for more compilations than this is dropped (see
/// [`ProjectWorld::evict_unused_files`]).
const MAX_UNUSED_COMPILES: u64 = 30;

/// Files up to this size (64 KB, every realistic `.typ` source and small
/// assets) are hashed in full, so a same-length edit in the middle with an
/// unchanged mtime is still caught. Larger files (images, fonts, data) hash
/// only their edges: re-reading them whole on every compilation would cost
/// far more than the case it guards against.
const FULL_HASH_MAX_SIZE: usize = 64 * 1024;

/// Size of the content edges hashed into the fingerprint of larger files
/// (first and last `SAMPLE_EDGE` bytes, 8 KB read at cache-check time).
/// A rewrite entirely in the middle of such a file keeps its fingerprint.
const SAMPLE_EDGE: usize = 4096;

fn hash_bytes(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn hash_sample(head: &[u8], tail: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    head.hash(&mut hasher);
    tail.hash(&mut hasher);
    hasher.finish()
}

/// Content hash from full bytes (cache fill, bytes already read).
fn sample_from_bytes(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    if len <= FULL_HASH_MAX_SIZE {
        return hash_bytes(bytes);
    }
    let head = &bytes[..len.min(SAMPLE_EDGE)];
    let tail = &bytes[len.saturating_sub(len.min(SAMPLE_EDGE))..];
    hash_sample(head, tail)
}

/// Content hash from the file itself (cache hit verification).
fn sample_from_file(path: &Path, len: u64) -> std::io::Result<u64> {
    if len <= FULL_HASH_MAX_SIZE as u64 {
        let bytes = std::fs::read(path)?;
        return Ok(hash_bytes(&bytes));
    }
    let edge = len.min(SAMPLE_EDGE as u64) as usize;
    let mut file = std::fs::File::open(path)?;
    let mut head = vec![0u8; edge];
    file.read_exact(&mut head)?;
    let mut tail = vec![0u8; edge];
    file.seek(std::io::SeekFrom::Start(len - edge as u64))?;
    file.read_exact(&mut tail)?;
    Ok(hash_sample(&head, &tail))
}

impl FileEntry {
    fn new(
        bytes: Vec<u8>,
        fingerprint: Option<(u64, Option<SystemTime>, u64)>,
        checked: u64,
    ) -> Self {
        Self {
            bytes: Bytes::new(bytes),
            source: None,
            source_stale: false,
            fingerprint,
            checked,
            used: 0,
        }
    }

    /// Replaces the bytes after a re-read from disk. The parsed source is kept
    /// (marked stale) so it can be updated incrementally.
    fn refresh(
        &mut self,
        bytes: Vec<u8>,
        fingerprint: Option<(u64, Option<SystemTime>, u64)>,
        checked: u64,
    ) {
        self.bytes = Bytes::new(bytes);
        self.fingerprint = fingerprint;
        self.checked = checked;
        self.source_stale = self.source.is_some();
    }

    fn source(&mut self, id: FileId) -> FileResult<Source> {
        let fresh = match &self.source {
            Some(_) if !self.source_stale => None,
            _ => {
                let contents =
                    std::str::from_utf8(&self.bytes).map_err(|_| FileError::InvalidUtf8)?;
                Some(contents.trim_start_matches('\u{feff}').to_owned())
            }
        };
        if let Some(text) = fresh {
            match &mut self.source {
                Some(source) => {
                    source.replace(&text);
                }
                None => self.source = Some(Source::new(id, text)),
            }
            self.source_stale = false;
        }
        Ok(self.source.clone().expect("source was just set"))
    }

    /// Whether the cached bytes still match the current on-disk state.
    ///
    /// Stats the file first (cheap), then hashes its first and last
    /// `SAMPLE_EDGE` bytes: on coarse-mtime filesystems this is what catches
    /// a same-length in-place rewrite that `(len, mtime)` would miss.
    fn is_current(&self, path: &Path) -> bool {
        let Some((len, mtime, sample)) = &self.fingerprint else {
            return false;
        };
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        if meta.len() != *len || meta.modified().ok() != *mtime {
            return false;
        }
        sample_from_file(path, *len)
            .map(|sample_now| sample_now == *sample)
            .unwrap_or(false)
    }
}

impl ProjectWorld {
    /// Resolves the on-disk path of a file id. For packages this may download
    /// and unpack the package, so it must be called without holding the
    /// `files` lock (holding it across network I/O would freeze preview, PDF
    /// export and click-to-jump, which all wait on that lock).
    fn resolve_path(&self, id: FileId) -> FileResult<PathBuf> {
        #[cfg(test)]
        self.resolve_calls.fetch_add(1, Ordering::Relaxed);
        let (root, path) = match id.root() {
            typst::syntax::VirtualRoot::Package(package) => {
                // Fetching file from package (may download it on first use).
                let package_dir = self.download_package(package)?;
                let path = id
                    .vpath()
                    .realize(&package_dir)
                    .map_err(|_| FileError::AccessDenied)?;
                (package_dir, path)
            }
            typst::syntax::VirtualRoot::Project => {
                let path = id
                    .vpath()
                    .realize(&self.root)
                    .map_err(|_| FileError::AccessDenied)?;
                (self.root.clone(), path)
            }
        };
        // Reject symlinks escaping the project root or package directory.
        if let Ok(canon_path) = path.canonicalize() {
            let canon_root = root.canonicalize().map_err(|_| FileError::AccessDenied)?;
            if !canon_path.starts_with(&canon_root) {
                return Err(FileError::AccessDenied);
            }
            return Ok(canon_path);
        }
        Ok(path)
    }

    /// Runs `f` on the up-to-date cache entry of `id`, reading the file from
    /// disk when it is not cached or changed on disk.
    ///
    /// An entry already validated in this compilation is served before
    /// resolving its path: `resolve_path` canonicalizes the file and its root
    /// (and stats package directories), which comemo would otherwise repeat
    /// for every query of the same file.
    ///
    /// A cached entry is validated against the disk at most once per
    /// compilation (see `generation`): a `stat` of the file (size + mtime)
    /// must match the fingerprint captured at read time AND its edge sample
    /// hash (first and last 4 KB) must be unchanged, the belt against
    /// coarse-mtime filesystems (see `is_current`). Files rewritten on disk
    /// (e.g. an image regenerated by an external script) are re-read on the
    /// next compilation, so callers never see stale bytes from the persistent
    /// world, while one compilation sees a consistent snapshot without
    /// repeating the I/O for every comemo query.
    fn with_entry<T>(
        &self,
        id: FileId,
        f: impl FnOnce(&mut FileEntry) -> FileResult<T>,
    ) -> FileResult<T> {
        let generation = self.generation;
        {
            let mut files = self.files.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(entry) = files.get_mut(&id)
                && entry.checked == generation
            {
                entry.used = self.compiles;
                return f(entry);
            }
        }

        // Not validated yet in this compilation: resolving may download a
        // package, so it runs without the `files` lock.
        let path = self.resolve_path(id)?;
        let mut files = self.files.lock().unwrap_or_else(|p| p.into_inner());

        let fresh = match files.get_mut(&id) {
            Some(entry) if entry.checked == generation => true,
            Some(entry) if entry.is_current(&path) => {
                entry.checked = generation;
                true
            }
            _ => false,
        };

        if !fresh {
            let content = match std::fs::read(&path) {
                Ok(content) => content,
                Err(error) => {
                    // Deleted (or unreadable) on disk: never serve the cache.
                    files.remove(&id);
                    return Err(FileError::from_io(error, &path));
                }
            };
            let fingerprint = std::fs::metadata(&path)
                .map(|meta| {
                    (
                        meta.len(),
                        meta.modified().ok(),
                        sample_from_bytes(&content),
                    )
                })
                .ok();
            match files.get_mut(&id) {
                Some(entry) => entry.refresh(content, fingerprint, generation),
                None => {
                    files.insert(id, FileEntry::new(content, fingerprint, generation));
                }
            }
        }

        let entry = files
            .get_mut(&id)
            .expect("entry was just validated or inserted");
        entry.used = self.compiles;
        f(entry)
    }

    /// Bytes of a project or package file (see [`Self::with_entry`]).
    fn file_bytes(&self, id: FileId) -> FileResult<Bytes> {
        self.with_entry(id, |entry| Ok(entry.bytes.clone()))
    }

    /// Parsed source of a project or package file, cached in the entry.
    fn file_source(&self, id: FileId) -> FileResult<Source> {
        self.with_entry(id, |entry| entry.source(id))
    }

    /// Locates the package on disk and returns the system path of the unpacked
    /// package, downloading it from Typst Universe if it is a `preview` package
    /// that is not available locally yet.
    ///
    /// Resolution order follows the Typst CLI / `typst-kit`: the package data
    /// directory (manually installed packages, including `@local/...`), then the
    /// package cache directory (packages fetched earlier by us or by Typst
    /// itself), then the network for `preview` packages only.
    fn download_package(&self, package: &PackageSpec) -> PackageResult<PathBuf> {
        let package_subdir = format!("{}/{}/{}", package.namespace, package.name, package.version);

        // (a) Manually installed package: `@local/...` and other namespaces live
        // in the data directory, next to an installed Typst's own packages.
        if let Some(data_dir) = &self.package_data {
            let path = data_dir.join(&package_subdir);
            if is_installed(&path) {
                return Ok(path);
            }
        }

        // (b) Already downloaded, either by us (`.ok` marker) or by the Typst
        // CLI, which writes no marker but always extracts a `typst.toml`.
        let path = self.package_cache.join(&package_subdir);
        if is_cached(&path) {
            return Ok(path);
        }

        // (c) Only Typst Universe serves packages over the network; any other
        // namespace (e.g. `local`) has to be installed in the data directory.
        // Asking the network for it would only stall or 404.
        if package.namespace != PREVIEW_NAMESPACE {
            return Err(PackageError::NotFound(package.clone()));
        }

        // (d) Download it into the cache directory.
        //
        // Downloads are serialized process-wide so that two concurrent compiles
        // don't unpack the same package twice. The lock covers only the network
        // round-trip and the extraction, never compilation, and a poisoned lock
        // (a panicking download) is recovered rather than propagated.
        let _download_guard = PACKAGE_DOWNLOAD_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        // Double-checked: another thread may have finished the same download
        // while this one was waiting for the lock.
        if is_cached(&path) {
            return Ok(path);
        }

        // A recent failure is given again without asking the network.
        if let Some(error) = recent_failure(package, Instant::now()) {
            return Err(error);
        }
        let result = self.fetch_package(package);
        remember_download(package, &result, Instant::now());
        result
    }

    /// Downloads `package` from the registry and installs it in the cache.
    fn fetch_package(&self, package: &PackageSpec) -> PackageResult<PathBuf> {
        let mut download = DownloadReport::start(package.to_string());
        let url = format!(
            "{}/{}/{}-{}.tar.gz",
            self.registry, package.namespace, package.name, package.version,
        );

        let response =
            retry(|| self.http.get(&url).call(), is_transient).map_err(|error| match error {
                // Typst Universe has no such package or version.
                ureq::Error::StatusCode(404) => PackageError::NotFound(package.clone()),
                error => PackageError::NetworkFailed(Some(eco_format!("{error}"))),
            })?;

        let body = response.into_body();
        let total = body.content_length();
        let name = package.to_string();
        let reader = ProgressReader::new(body.into_reader(), |received| {
            report(DownloadEvent::Progress {
                package: name.clone(),
                received,
                total,
            })
        });
        let raw_archive = decode_package_archive(
            reader,
            MAX_COMPRESSED_ARCHIVE_SIZE,
            MAX_DECOMPRESSED_ARCHIVE_SIZE,
        )?;

        let installed = self.install_archive(package, &raw_archive)?;
        download.ok = true;
        Ok(installed)
    }

    /// Unpacks a downloaded archive into the package cache and returns the path
    /// of the unpacked package.
    ///
    /// The archive is extracted into a unique temporary directory next to its
    /// final destination and only then atomically renamed into place, so neither
    /// a killed process nor a concurrently running Typst CLI can ever observe a
    /// half-extracted package directory. This matters because `is_cached` trusts
    /// any directory that already contains a `typst.toml`, which a partial
    /// extraction may well have written before dying.
    fn install_archive(&self, package: &PackageSpec, raw_archive: &[u8]) -> PackageResult<PathBuf> {
        let package_subdir = format!("{}/{}/{}", package.namespace, package.name, package.version);
        let path = self.package_cache.join(&package_subdir);
        let parent = path.parent().ok_or_else(|| {
            PackageError::Other(Some(eco_format!("invalid package path {}", path.display())))
        })?;

        // The temporary directory must live on the same mount point as its final
        // destination, otherwise the rename below is not atomic.
        std::fs::create_dir_all(parent)
            .map_err(|error| PackageError::Other(Some(eco_format!("{error}"))))?;

        // Removed on drop (unless it was renamed away), so no early return below
        // can leave a half-extracted directory behind.
        let temp_dir = TempPackageDir::create(parent, &package.version)
            .map_err(|error| PackageError::Other(Some(eco_format!("{error}"))))?;

        let mut archive = tar::Archive::new(raw_archive);
        archive
            .unpack(temp_dir.path())
            .map_err(|error| PackageError::MalformedArchive(Some(eco_format!("{error}"))))?;

        // Only a complete extraction is marked as ok; the marker travels with the
        // directory through the rename, so `is_cached` still accepts it.
        std::fs::write(temp_dir.path().join(".ok"), b"")
            .map_err(|error| PackageError::MalformedArchive(Some(eco_format!("{error}"))))?;

        // A leftover directory that `is_cached` rejects (half-extracted by an
        // older version, or corrupted) must not make the rename fail: nothing
        // trusts it, so it is replaced. A valid package is never removed here.
        if path.exists() && !is_cached(&path) {
            std::fs::remove_dir_all(&path)
                .map_err(|error| PackageError::Other(Some(eco_format!("{error}"))))?;
        }

        // Atomically publish the finished package. If the rename fails, dropping
        // the guard removes our copy.
        match std::fs::rename(temp_dir.path(), &path) {
            Ok(()) => Ok(path),
            // Another process (e.g. the Typst CLI) installed the same package
            // first: keep its copy, drop ours.
            Err(_) if is_cached(&path) => Ok(path),
            Err(error) => Err(PackageError::Other(Some(eco_format!("{error}")))),
        }
    }
}

/// Completion and tooltips (`typst-ide`) use the same world as compilation.
impl typst_ide::IdeWorld for ProjectWorld {
    fn upcast(&self) -> &dyn typst::World {
        self
    }

    /// The packages of Typst Universe (see [`set_universe_packages`]), and
    /// the ones on this computer: installed in the data directory
    /// (`@local`...) or downloaded to the cache, so that completion still
    /// works offline.
    fn packages(&self) -> &[PackageEntry] {
        self.packages.get_or_init(|| {
            let universe = universe_packages();
            let mut packages: Vec<PackageEntry> = universe.as_deref().unwrap_or_default().to_vec();
            let mut known: std::collections::HashSet<PackageSpec> =
                packages.iter().map(|(spec, _)| spec.clone()).collect();
            let local = self
                .package_data
                .iter()
                .flat_map(|dir| packages_in(dir, is_installed))
                .chain(packages_in(&self.package_cache, is_cached));
            for spec in local {
                if known.insert(spec.clone()) {
                    packages.push((spec, None));
                }
            }
            packages
        })
    }

    /// The files of the project folder, for the completion of paths
    /// (`image("`, `#include "`...).
    fn files(&self) -> Vec<FileId> {
        project_files(&self.root)
    }
}

impl typst::World for ProjectWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    /// Project fonts first, then the system and embedded ones (see `Fonts`).
    fn book(&self) -> &LazyHash<FontBook> {
        self.fonts.book()
    }

    fn main(&self) -> FileId {
        self.source.id()
    }

    /// The main and the overlaid files from the editor, the others from the
    /// cache or the disk.
    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.source.id() {
            Ok(self.source.clone())
        } else if let Some(overlay) = self.overlay.as_ref().filter(|o| o.id() == id) {
            Ok(overlay.clone())
        } else {
            self.file_source(id)
        }
    }

    /// Raw bytes of a file (images, data, `read()`). The main file and the overlaid file are served from the editor content,
    /// like their source (e.g. `read("chapter.typ")`).
    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.source.id() {
            return Ok(Bytes::from_string(self.source.text().to_owned()));
        }
        if let Some(overlay) = self.overlay.as_ref().filter(|o| o.id() == id) {
            return Ok(Bytes::from_string(overlay.text().to_owned()));
        }
        self.file_bytes(id)
    }

    fn font(&self, id: usize) -> Option<Font> {
        self.fonts.font(id)
    }

    /// Date of the compilation, local unless an offset is given.
    fn today(&self, offset: Option<typst::foundations::Duration>) -> Option<Datetime> {
        today_at(self.now, offset)
    }
}

/// The current time with the system's UTC offset.
fn local_now() -> chrono::DateTime<chrono::FixedOffset> {
    chrono::Local::now().fixed_offset()
}

/// Date of `now`, in its own (local) offset when `offset` is `None`, like the
/// Typst CLI, or at the given UTC offset otherwise.
fn today_at(
    now: chrono::DateTime<chrono::FixedOffset>,
    offset: Option<typst::foundations::Duration>,
) -> Option<Datetime> {
    use chrono::Datelike;
    let date = match offset {
        None => now.date_naive(),
        Some(duration) => {
            let seconds = time::Duration::from(duration).whole_seconds();
            let offset = chrono::FixedOffset::east_opt(seconds.try_into().ok()?)?;
            now.with_timezone(&offset).date_naive()
        }
    };
    Datetime::from_ymd(
        date.year(),
        date.month().try_into().ok()?,
        date.day().try_into().ok()?,
    )
}

/// Fonts of a world: the project's own font files first, so that they win
/// over a system font of the same family, then the shared system and embedded
/// fonts. Indices of the combined book follow that order.
struct Fonts {
    shared: Arc<FontStore>,
    project: FontStore,
    /// Project fonts followed by the shared ones. `None` while the project
    /// has no font, the shared book being served as it is.
    book: Option<LazyHash<FontBook>>,
    /// [`ProjectWorld::load_project_fonts`] was called.
    project_enabled: bool,
    /// The project folder must be scanned again before the next compilation.
    project_dirty: bool,
}

impl Fonts {
    fn new(shared: Arc<FontStore>) -> Self {
        Self {
            shared,
            project: FontStore::new(),
            book: None,
            project_enabled: false,
            project_dirty: false,
        }
    }

    fn load_project(&mut self, root: &Path) {
        self.project_dirty = false;
        let mut project = FontStore::new();
        project.extend(scan_project_fonts(root));
        self.book = (project_len(&project) > 0).then(|| {
            let mut book = FontBook::new();
            for store in [&project, &*self.shared] {
                let infos = (0..).map_while(|index| store.book().info(index));
                for info in infos {
                    book.push(info.clone());
                }
            }
            LazyHash::new(book)
        });
        self.project = project;
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.book.as_ref().unwrap_or_else(|| self.shared.book())
    }

    fn font(&self, index: usize) -> Option<Font> {
        if self.book.is_none() {
            return self.shared.font(index);
        }
        let project = project_len(&self.project);
        if index < project {
            self.project.font(index)
        } else {
            self.shared.font(index - project)
        }
    }
}

/// Number of fonts in a store.
fn project_len(store: &FontStore) -> usize {
    (0..)
        .take_while(|&index| store.book().info(index).is_some())
        .count()
}

/// Extensions of the font files picked up in a project folder.
const FONT_EXTENSIONS: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

/// Folders under this depth below the project root are not searched for fonts.
const PROJECT_FONT_MAX_DEPTH: usize = 4;

/// Folders under this depth below the project root are not listed for the
/// completion of file paths.
const PROJECT_FILES_MAX_DEPTH: usize = 8;

/// At most this many folder entries are looked at when searching a project
/// (for fonts, or for the files completion proposes), so a project opened on
/// a huge folder (or the home directory, when no project is open) cannot
/// stall a compilation.
const PROJECT_SCAN_MAX_ENTRIES: usize = 10_000;

fn is_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            FONT_EXTENSIONS
                .iter()
                .any(|font| ext.eq_ignore_ascii_case(font))
        })
}

/// Calls `visit` on each file of the project folder `root`, in name order,
/// down to `max_depth` folders below it. Hidden folders, `target` and
/// `node_modules` are skipped, and so are symlinks, which could lead out of
/// the project. At most [`PROJECT_SCAN_MAX_ENTRIES`] entries are looked at.
fn walk_project(root: &Path, max_depth: usize, mut visit: impl FnMut(&Path)) {
    let mut seen = 0;
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        let mut subdirs = Vec::new();
        for entry in entries {
            seen += 1;
            if seen > PROJECT_SCAN_MAX_ENTRIES {
                return;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let skipped = name.starts_with('.') || name == "target" || name == "node_modules";
                if !skipped && depth < max_depth {
                    subdirs.push((path, depth + 1));
                }
            } else if kind.is_file() {
                visit(&path);
            }
        }
        // Depth first, in name order.
        stack.extend(subdirs.into_iter().rev());
    }
}

/// Font files of a project folder, in a stable (sorted) order (see
/// [`walk_project`]).
fn scan_project_fonts(root: &Path) -> Vec<(FontPath, FontInfo)> {
    let mut fonts = Vec::new();
    walk_project(root, PROJECT_FONT_MAX_DEPTH, |path| {
        if !is_font_file(path) {
            return;
        }
        let Ok(data) = std::fs::read(path) else {
            return;
        };
        for (index, info) in FontInfo::iter(&data).enumerate() {
            let index = index as u32;
            fonts.push((
                FontPath {
                    path: path.to_path_buf(),
                    index,
                },
                info,
            ));
        }
    });
    fonts
}

/// The files of a project folder that completion proposes (see
/// [`walk_project`]), hidden files left out.
fn project_files(root: &Path) -> Vec<FileId> {
    let mut files = Vec::new();
    walk_project(root, PROJECT_FILES_MAX_DEPTH, |path| {
        let hidden = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'));
        if !hidden && let Ok(vpath) = VirtualPath::virtualize(root, path) {
            files.push(RootedPath::new(typst::syntax::VirtualRoot::Project, vpath).intern());
        }
    });
    files
}

/// Runs `f` a second time when its first error is `transient`.
fn retry<T, E>(
    mut f: impl FnMut() -> Result<T, E>,
    transient: impl Fn(&E) -> bool,
) -> Result<T, E> {
    match f() {
        Err(error) if transient(&error) => f(),
        result => result,
    }
}

/// Whether a failed download may succeed if tried again at once: a server
/// error, rate limiting or a dropped connection. A missing package (404) or a
/// timeout is not retried: the first would fail the same way, the second would
/// double the wait.
fn is_transient(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::StatusCode(status) => *status >= 500 || *status == 429,
        ureq::Error::Io(_) | ureq::Error::ConnectionFailed => true,
        _ => false,
    }
}

/// Reads a compressed package archive with a bounded byte limit and decompresses
/// it with an explicit output limit so a malformed or hostile response cannot
/// exhaust memory.
fn decode_package_archive(
    reader: impl Read,
    max_compressed: usize,
    max_decompressed: usize,
) -> PackageResult<Vec<u8>> {
    let mut compressed = Vec::new();
    reader
        .take(max_compressed as u64 + 1)
        .read_to_end(&mut compressed)
        .map_err(|error| PackageError::NetworkFailed(Some(eco_format!("{error}"))))?;
    if compressed.len() > max_compressed {
        return Err(PackageError::MalformedArchive(Some(eco_format!(
            "compressed package archive exceeds {max_compressed} bytes"
        ))));
    }
    let options = zune_inflate::DeflateOptions::default().set_limit(max_decompressed);
    let decompressed = zune_inflate::DeflateDecoder::new_with_options(&compressed, options)
        .decode_gzip()
        .map_err(|error| PackageError::MalformedArchive(Some(eco_format!("{error}"))))?;
    if decompressed.len() > max_decompressed {
        return Err(PackageError::MalformedArchive(Some(eco_format!(
            "decompressed package archive exceeds {max_decompressed} bytes"
        ))));
    }
    Ok(decompressed)
}

/// Whether a package directory in the cache is complete and can be trusted.
///
/// Our own downloads carry the `.ok` marker, which is written only after a
/// successful extraction. Packages downloaded by the Typst CLI / `typst-kit`
/// have no such marker, but always contain a `typst.toml` manifest, so that is
/// accepted too. Bare, pre-existing or half-extracted directories are still
/// re-downloaded instead of trusted.
fn is_cached(path: &Path) -> bool {
    path.join(".ok").is_file() || is_installed(path)
}

/// Whether the directory holds an installed package, i.e. a `typst.toml`
/// manifest file. This is the only validity check used for the package data
/// directory (manually installed packages have no `.ok` marker).
fn is_installed(path: &Path) -> bool {
    path.join("typst.toml").is_file()
}

/// A unique temporary directory inside the package cache, in which an archive is
/// unpacked before being atomically renamed into place.
///
/// The directory is removed on drop unless it was renamed away, so a failed
/// download can never leave a half-extracted package behind. Its name carries
/// the process id and a process-wide sequence number, so concurrent downloads
/// and leftovers from a killed process never collide (a leftover is skipped,
/// never reused).
struct TempPackageDir(PathBuf);

impl TempPackageDir {
    /// Creates `<parent>/.<version>.<pid>.<seq>.tmp`.
    fn create(parent: &Path, version: &PackageVersion) -> std::io::Result<Self> {
        for _ in 0..64 {
            let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(".{version}.{}.{seq}.tmp", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                // A leftover from a killed process or a concurrent download: take
                // the next sequence number instead of reusing a dirty directory.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not create a unique temporary package directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPackageDir {
    fn drop(&mut self) {
        // After a successful install the directory was renamed away, so there is
        // nothing left to remove.
        if let Err(error) = std::fs::remove_dir_all(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("failed to clear {}: {error}", self.0.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::tempdir;
    use typst::World;
    use typst::syntax::{RootedPath, VirtualPath, VirtualRoot};

    fn project_file_id(rel: &str) -> FileId {
        RootedPath::new(VirtualRoot::Project, VirtualPath::new(rel).unwrap()).intern()
    }

    /// A world whose package directories point into `dir`, so no test ever
    /// reads (or downloads into) the real `~/.cache/typst` or `~/.local/share/typst`.
    fn world_with_package_dirs(
        dir: &std::path::Path,
        package_cache: &std::path::Path,
        package_data: Option<&std::path::Path>,
    ) -> ProjectWorld {
        let mut world = ProjectWorld::new(dir, "= test");
        world.package_cache = package_cache.to_path_buf();
        world.package_data = package_data.map(Path::to_path_buf);
        world
    }

    /// A hermetic world plus the package cache/data directories it uses.
    fn package_world(dir: &std::path::Path) -> (ProjectWorld, PathBuf, PathBuf) {
        let cache = dir.join("cache").join("typst").join("packages");
        let data = dir.join("data").join("typst").join("packages");
        let world = world_with_package_dirs(dir, &cache, Some(&data));
        (world, cache, data)
    }

    fn test_world(dir: &std::path::Path) -> (ProjectWorld, PathBuf) {
        let world = world_with_package_dirs(
            dir,
            &dir.join("cache").join("typst").join("packages"),
            Some(&dir.join("data").join("typst").join("packages")),
        );
        (world, dir.join("img.png"))
    }

    #[test]
    fn today_is_the_local_date_not_the_utc_one() {
        use chrono::TimeZone;
        // 00:30 in Paris on 12 December is still 11 December in UTC.
        let paris = chrono::FixedOffset::east_opt(3600).unwrap();
        let now = paris.with_ymd_and_hms(2026, 12, 12, 0, 30, 0).unwrap();

        assert_eq!(today_at(now, None), Datetime::from_ymd(2026, 12, 12));
        let utc = typst::foundations::Duration::from(time::Duration::ZERO);
        assert_eq!(today_at(now, Some(utc)), Datetime::from_ymd(2026, 12, 11));
        let tokyo = typst::foundations::Duration::from(time::Duration::hours(9));
        assert_eq!(today_at(now, Some(tokyo)), Datetime::from_ymd(2026, 12, 12));
    }

    #[test]
    fn file_entries_are_re_read_when_disk_content_changes() {
        let dir = tempdir().unwrap();
        let (mut world, img_path) = test_world(dir.path());
        std::fs::write(&img_path, b"v1").unwrap();
        let id = project_file_id("img.png");

        let first = world.file(id).unwrap();
        assert_eq!(&first[..], b"v1");

        // External rewrite, e.g. a script regenerating the image in place.
        // Use a different length so the (len, mtime) fingerprint always changes
        // even on filesystems with coarse mtime resolution (CI, tmpfs, NFS).
        std::fs::write(&img_path, b"version-2").unwrap();

        // Same world, cache NOT reset: the staleness check of the next
        // compilation must re-read it.
        world.begin_compile();
        let second = world.file(id).unwrap();
        assert_eq!(&second[..], b"version-2");
    }

    #[test]
    fn unchanged_files_are_served_from_cache() {
        let dir = tempdir().unwrap();
        let (world, img_path) = test_world(dir.path());
        std::fs::write(&img_path, b"content").unwrap();
        let id = project_file_id("img.png");

        let first = world.file(id).unwrap();
        let second = world.file(id).unwrap();
        assert_eq!(&first[..], &second[..]);
    }

    #[test]
    fn disk_is_checked_once_per_compilation() {
        let dir = tempdir().unwrap();
        let (mut world, img_path) = test_world(dir.path());
        std::fs::write(&img_path, b"v1").unwrap();
        let id = project_file_id("img.png");
        assert_eq!(&world.file(id).unwrap()[..], b"v1");

        // Within one compilation the snapshot stays consistent: no further
        // disk access, even though the file changed meanwhile.
        std::fs::write(&img_path, b"version-2").unwrap();
        assert_eq!(&world.file(id).unwrap()[..], b"v1");

        world.begin_compile();
        assert_eq!(&world.file(id).unwrap()[..], b"version-2");
    }

    #[test]
    fn path_is_resolved_once_per_compilation() {
        let dir = tempdir().unwrap();
        let (mut world, img_path) = test_world(dir.path());
        std::fs::write(&img_path, b"v1").unwrap();
        std::fs::write(dir.path().join("chapter.typ"), "= One").unwrap();
        let img = project_file_id("img.png");
        let chapter = project_file_id("chapter.typ");
        let calls = |world: &ProjectWorld| world.resolve_calls.load(Ordering::Relaxed);

        for _ in 0..5 {
            world.file(img).unwrap();
            world.source(chapter).unwrap();
        }
        assert_eq!(calls(&world), 2, "one resolution per file and compilation");

        world.begin_compile();
        for _ in 0..5 {
            world.file(img).unwrap();
            world.source(chapter).unwrap();
        }
        assert_eq!(
            calls(&world),
            4,
            "the next compilation checks each file again"
        );
    }

    #[test]
    fn files_unused_for_many_compilations_are_evicted() {
        let dir = tempdir().unwrap();
        let (mut world, img_path) = test_world(dir.path());
        std::fs::write(&img_path, b"image").unwrap();
        std::fs::write(dir.path().join("kept.typ"), "= Kept").unwrap();
        let img = project_file_id("img.png");
        let kept = project_file_id("kept.typ");
        let cached = |world: &ProjectWorld, id| world.files.lock().unwrap().contains_key(&id);

        // One compilation uses both files, the next ones only `kept.typ`.
        let compile = |world: &mut ProjectWorld, files: &[FileId]| {
            world.begin_compile();
            for &id in files {
                world.file(id).unwrap();
            }
            world.evict_unused_files();
        };
        compile(&mut world, &[img, kept]);
        for _ in 0..MAX_UNUSED_COMPILES {
            compile(&mut world, &[kept]);
        }
        assert!(cached(&world, img), "still within the limit");

        // Completions and tooltips load the sources without compiling: they
        // do not age the cache.
        for _ in 0..3 * MAX_UNUSED_COMPILES {
            world.begin_compile();
        }
        assert!(cached(&world, img), "hovers are not compilations");

        compile(&mut world, &[kept]);
        assert!(!cached(&world, img), "unused for too long");
        assert!(cached(&world, kept), "a file used at every compile stays");
        // An evicted file is simply read again.
        assert_eq!(&world.file(img).unwrap()[..], b"image");
    }

    /// Bytes of an embedded font, to write as a project font file.
    fn font_file_bytes() -> (Vec<u8>, String) {
        let (font, info) = typst_kit::fonts::embedded().next().unwrap();
        (font.data().to_vec(), info.family)
    }

    #[test]
    fn project_fonts_come_first_and_follow_the_folder() {
        let dir = tempdir().unwrap();
        let (mut world, _) = test_world(dir.path());
        let shared = get_fonts();
        let shared_len = project_len(&shared);

        // Not enabled: the shared book as it is.
        world.begin_compile();
        assert!(std::ptr::eq(world.book(), shared.book()));

        let (data, family) = font_file_bytes();
        std::fs::create_dir_all(dir.path().join("fonts")).unwrap();
        let font_path = dir.path().join("fonts").join("Mine.TTF");
        std::fs::write(&font_path, &data).unwrap();
        // Hidden folders and `node_modules` are skipped.
        for skipped in [".git", "node_modules"] {
            std::fs::create_dir_all(dir.path().join(skipped)).unwrap();
            std::fs::write(dir.path().join(skipped).join("x.ttf"), &data).unwrap();
        }

        world.load_project_fonts();
        world.begin_compile();
        assert_eq!(world.book().info(0).unwrap().family, family);
        assert!(world.book().info(shared_len).is_some());
        assert!(
            world.book().info(shared_len + 1).is_none(),
            "one project font only"
        );
        assert_eq!(world.font(0).unwrap().data().as_slice(), &data[..]);
        assert_eq!(
            world.font(1).unwrap().data().as_slice(),
            shared.font(0).unwrap().data().as_slice()
        );

        // A non-font file does not trigger a rescan, a font file does.
        std::fs::remove_file(&font_path).unwrap();
        world.reset_file(&dir.path().join("main.typ"));
        world.begin_compile();
        assert!(world.book().info(shared_len).is_some());
        world.reset_file(&font_path);
        world.begin_compile();
        assert!(std::ptr::eq(world.book(), shared.book()));
    }

    #[test]
    fn progress_is_reported_by_steps_and_at_the_end() {
        let size = PROGRESS_STEP as usize * 3 + 100;
        let data = vec![7u8; size];
        let mut seen = Vec::new();
        let mut reader = ProgressReader::new(&data[..], |received| seen.push(received));
        let mut out = Vec::new();
        // Small reads, like a network body.
        let mut buf = [0u8; 1000];
        loop {
            let n = reader.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        assert_eq!(out, data);
        assert_eq!(seen.len(), 3, "two full steps, then the end: {seen:?}");
        assert!(seen[0] >= PROGRESS_STEP && seen[0] < PROGRESS_STEP + 1000);
        assert_eq!(*seen.last().unwrap(), size as u64);
    }

    #[test]
    fn a_small_download_is_reported_once_at_the_end() {
        let data = [1u8; 10];
        let mut seen = Vec::new();
        let mut reader = ProgressReader::new(&data[..], |received| seen.push(received));
        std::io::copy(&mut reader, &mut std::io::sink()).unwrap();
        assert_eq!(seen, vec![10]);
    }

    #[test]
    fn only_transient_download_errors_are_retried() {
        assert!(is_transient(&ureq::Error::StatusCode(503)));
        assert!(is_transient(&ureq::Error::StatusCode(429)));
        assert!(is_transient(&ureq::Error::ConnectionFailed));
        assert!(!is_transient(&ureq::Error::StatusCode(404)));
        assert!(!is_transient(&ureq::Error::Timeout(ureq::Timeout::Global)));

        let mut calls = 0;
        let result: Result<(), u16> = retry(
            || {
                calls += 1;
                Err(404)
            },
            |status| *status >= 500,
        );
        assert_eq!((result, calls), (Err(404), 1));

        let mut calls = 0;
        let result = retry(
            || {
                calls += 1;
                if calls == 1 { Err(503) } else { Ok(()) }
            },
            |status| *status >= 500,
        );
        assert_eq!((result, calls), (Ok(()), 2));
    }

    #[test]
    fn imported_sources_are_parsed_once_and_updated_in_place() {
        let dir = tempdir().unwrap();
        let (mut world, _) = test_world(dir.path());
        let path = dir.path().join("chapter.typ");
        std::fs::write(&path, "= One").unwrap();
        let id = project_file_id("chapter.typ");

        let first = world.source(id).unwrap();
        world.begin_compile();
        let second = world.source(id).unwrap();
        // Same parsed tree (Arc), not a fresh parse.
        assert!(std::ptr::eq(first.root(), second.root()));

        std::fs::write(&path, "= Two, longer").unwrap();
        world.begin_compile();
        let third = world.source(id).unwrap();
        assert_eq!(third.text(), "= Two, longer");
        assert_eq!(third.id(), id);
    }

    #[test]
    fn deleted_files_are_not_served_from_cache() {
        let dir = tempdir().unwrap();
        let (mut world, img_path) = test_world(dir.path());
        std::fs::write(&img_path, b"content").unwrap();
        let id = project_file_id("img.png");
        assert!(world.file(id).is_ok());

        std::fs::remove_file(&img_path).unwrap();
        world.begin_compile();
        assert!(
            world.file(id).is_err(),
            "a file deleted on disk must not be served from the cache"
        );
    }

    #[test]
    fn package_dir_without_ok_marker_is_not_trusted() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("package");
        std::fs::create_dir_all(&path).unwrap();

        assert!(
            !is_cached(&path),
            "a bare directory must not count as a cached package"
        );

        std::fs::write(path.join(".ok"), b"").unwrap();
        assert!(is_cached(&path));
    }

    #[test]
    fn package_dir_with_typst_toml_is_trusted_without_ok_marker() {
        // The Typst CLI / typst-kit write no `.ok` marker, but a complete package
        // always contains a `typst.toml` manifest, so such a directory is reused.
        let dir = tempdir().unwrap();
        let path = dir.path().join("package");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("typst.toml"), b"[package]\nname = \"p\"\n").unwrap();

        assert!(!path.join(".ok").exists());
        assert!(
            is_cached(&path),
            "a Typst-downloaded package must be reused"
        );
        assert!(is_installed(&path));
    }

    #[test]
    fn package_in_data_dir_is_used_without_network() {
        let dir = tempdir().unwrap();
        let (world, cache, data) = package_world(dir.path());
        let spec: PackageSpec = "@local/mypkg:1.0.0".parse().unwrap();
        let package_dir = data.join("local").join("mypkg").join("1.0.0");
        std::fs::create_dir_all(&package_dir).unwrap();
        std::fs::write(
            package_dir.join("typst.toml"),
            b"[package]\nname = \"mypkg\"\n",
        )
        .unwrap();

        let found = world.download_package(&spec).unwrap();
        assert_eq!(found, package_dir);
        assert!(
            !cache.exists(),
            "a package from the data directory must not touch the cache or the network"
        );
    }

    #[test]
    fn preview_package_in_cache_without_ok_marker_is_reused() {
        let dir = tempdir().unwrap();
        let (world, cache, data) = package_world(dir.path());
        let spec: PackageSpec = "@preview/cetz:0.3.4".parse().unwrap();
        let package_dir = cache.join("preview").join("cetz").join("0.3.4");
        std::fs::create_dir_all(&package_dir).unwrap();
        std::fs::write(
            package_dir.join("typst.toml"),
            b"[package]\nname = \"cetz\"\n",
        )
        .unwrap();

        let found = world.download_package(&spec).unwrap();
        assert_eq!(found, package_dir);
        assert!(
            !package_dir.join(".ok").exists(),
            "reusing a package must not invent the `.ok` marker"
        );
        assert!(
            !data.exists(),
            "a cached package is not copied into the data directory"
        );
    }

    #[test]
    fn absent_non_preview_package_is_not_found_without_network() {
        let dir = tempdir().unwrap();
        let (world, cache, _data) = package_world(dir.path());
        let spec: PackageSpec = "@local/absent:0.1.0".parse().unwrap();

        match world.download_package(&spec) {
            Err(PackageError::NotFound(missing)) => assert_eq!(missing, spec),
            other => panic!("expected PackageError::NotFound, got {other:?}"),
        }
        assert!(
            !cache.exists(),
            "a missing `local` package must not create a cache entry or hit the network"
        );
    }

    #[test]
    fn package_downloads_are_bounded_in_time() {
        let dir = tempdir().unwrap();
        let (world, _, _) = package_world(dir.path());
        let timeouts = world.http.config().timeouts();
        assert_eq!(
            (timeouts.connect, timeouts.recv_body),
            (Some(CONNECT_TIMEOUT), Some(BODY_TIMEOUT)),
            "a stalled package download must time out instead of freezing the app"
        );
    }

    #[test]
    fn package_dirs_use_the_typst_standard_layout() {
        let suffix = Path::new("typst").join("packages");
        assert!(package_cache_dir().ends_with(&suffix));
        if let Some(data) = package_data_dir() {
            assert!(data.ends_with(&suffix));
        }
    }

    #[test]
    fn package_download_lock_recovers_from_poisoning() {
        // A panicking download poisons the process-wide lock; later downloads must
        // still run instead of propagating the poison to unrelated compilations.
        let _ = std::panic::catch_unwind(|| {
            let _guard = PACKAGE_DOWNLOAD_LOCK.lock().unwrap();
            panic!("poison the download lock");
        });
        assert!(PACKAGE_DOWNLOAD_LOCK.is_poisoned());
        let _guard = PACKAGE_DOWNLOAD_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }

    /// Builds an in-memory (uncompressed) tar archive laid out like a Typst
    /// Universe package tarball: the package contents at the archive root.
    fn test_archive(version: &str) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, content) in [
            (
                "typst.toml",
                format!("[package]\nname = \"mypkg\"\nversion = \"{version}\"\n"),
            ),
            ("lib.typ", "#let hello = 1\n".to_string()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, name, content.as_bytes())
                .unwrap();
        }
        builder.into_inner().unwrap()
    }

    /// Names of the entries in `parent` (empty if the directory does not exist).
    fn entries(parent: &Path) -> Vec<String> {
        std::fs::read_dir(parent)
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn install_archive_extracts_atomically_and_leaves_no_temp_dir() {
        let dir = tempdir().unwrap();
        let (world, cache, _data) = package_world(dir.path());
        let spec: PackageSpec = "@preview/mypkg:1.0.0".parse().unwrap();

        let installed = world
            .install_archive(&spec, &test_archive("1.0.0"))
            .unwrap();

        assert_eq!(installed, cache.join("preview").join("mypkg").join("1.0.0"));
        assert_eq!(
            std::fs::read(installed.join("lib.typ")).unwrap(),
            b"#let hello = 1\n"
        );
        assert!(
            installed.join(".ok").is_file(),
            "our own downloads must keep writing the marker"
        );
        assert!(is_cached(&installed));
        assert_eq!(
            entries(installed.parent().unwrap()),
            vec!["1.0.0".to_string()],
            "no temporary directory may survive a successful install"
        );
        // The installed package is then served from the cache, without network.
        assert_eq!(world.download_package(&spec).unwrap(), installed);
    }

    #[test]
    fn install_archive_replaces_an_untrusted_package_dir() {
        let dir = tempdir().unwrap();
        let (world, cache, _data) = package_world(dir.path());
        let spec: PackageSpec = "@preview/stale:1.0.0".parse().unwrap();
        let package_dir = cache.join("preview").join("stale").join("1.0.0");
        // Half-extracted leftover from an older version: no `typst.toml`, no `.ok`.
        std::fs::create_dir_all(&package_dir).unwrap();
        std::fs::write(package_dir.join("junk.txt"), b"junk").unwrap();
        assert!(!is_cached(&package_dir));

        let installed = world
            .install_archive(&spec, &test_archive("1.0.0"))
            .unwrap();

        assert_eq!(installed, package_dir);
        assert!(installed.join("typst.toml").is_file());
        assert!(
            !installed.join("junk.txt").exists(),
            "an untrusted directory must be replaced, not merged"
        );
    }

    #[test]
    fn install_archive_keeps_a_concurrently_installed_package() {
        let dir = tempdir().unwrap();
        let (world, cache, _data) = package_world(dir.path());
        let spec: PackageSpec = "@preview/raced:1.0.0".parse().unwrap();
        let package_dir = cache.join("preview").join("raced").join("1.0.0");
        // Another process (e.g. the Typst CLI) won the race and installed first.
        std::fs::create_dir_all(&package_dir).unwrap();
        std::fs::write(
            package_dir.join("typst.toml"),
            b"[package]\nname = \"raced\"\n",
        )
        .unwrap();
        std::fs::write(package_dir.join("marker"), b"winner").unwrap();

        let installed = world
            .install_archive(&spec, &test_archive("1.0.0"))
            .unwrap();

        assert_eq!(installed, package_dir);
        assert_eq!(std::fs::read(installed.join("marker")).unwrap(), b"winner");
        assert!(
            !installed.join("lib.typ").exists(),
            "our losing copy must not be merged into theirs"
        );
        assert_eq!(
            entries(package_dir.parent().unwrap()),
            vec!["1.0.0".to_string()],
            "our temporary directory must be removed"
        );
    }

    #[test]
    fn failed_install_cleans_up_the_temp_dir() {
        let dir = tempdir().unwrap();
        let (world, cache, _data) = package_world(dir.path());
        let spec: PackageSpec = "@preview/broken:0.1.0".parse().unwrap();

        // Corrupt the first header: tar rejects it with a checksum mismatch.
        let mut broken = test_archive("0.1.0");
        broken[0] ^= 0xFF;

        let error = world.install_archive(&spec, &broken).unwrap_err();
        assert!(
            matches!(error, PackageError::MalformedArchive(_)),
            "got {error:?}"
        );

        let package_dir = cache.join("preview").join("broken").join("0.1.0");
        assert!(
            !package_dir.exists(),
            "a failed install must not publish anything"
        );
        assert_eq!(
            entries(package_dir.parent().unwrap()),
            Vec::<String>::new(),
            "a failed install must remove its temporary directory"
        );
    }

    #[test]
    fn existing_package_dir_is_reused_without_creating_temp_dirs() {
        let dir = tempdir().unwrap();
        let (world, cache, _data) = package_world(dir.path());
        let spec: PackageSpec = "@preview/mypkg:1.0.0".parse().unwrap();
        let package_dir = cache.join("preview").join("mypkg").join("1.0.0");
        std::fs::create_dir_all(&package_dir).unwrap();
        std::fs::write(
            package_dir.join("typst.toml"),
            b"[package]\nname = \"mypkg\"\n",
        )
        .unwrap();

        assert_eq!(world.download_package(&spec).unwrap(), package_dir);
        assert_eq!(
            entries(package_dir.parent().unwrap()),
            vec!["1.0.0".to_string()],
            "an already installed package must not create a temporary directory"
        );
    }

    #[test]
    fn temp_dirs_are_unique_siblings_and_removed_on_drop() {
        let dir = tempdir().unwrap();
        let parent = dir.path().join("preview").join("mypkg");
        std::fs::create_dir_all(&parent).unwrap();
        let version: PackageVersion = "1.2.3".parse().unwrap();

        let first = TempPackageDir::create(&parent, &version).unwrap();
        let second = TempPackageDir::create(&parent, &version).unwrap();

        for temp in [first.path(), second.path()] {
            assert_eq!(temp.parent(), Some(parent.as_path()));
            let name = temp.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with(".1.2.3."), "unexpected temp name {name}");
            assert!(
                name.contains(&std::process::id().to_string()),
                "unexpected temp name {name}"
            );
            assert!(name.ends_with(".tmp"), "unexpected temp name {name}");
            assert!(temp.is_dir());
        }
        assert_ne!(
            first.path(),
            second.path(),
            "concurrent downloads must not share a temporary directory"
        );

        let first_path = first.path().to_path_buf();
        let second_path = second.path().to_path_buf();
        drop(first);
        drop(second);
        assert!(
            !first_path.exists(),
            "dropping the guard must remove the temp dir"
        );
        assert!(
            !second_path.exists(),
            "dropping the guard must remove the temp dir"
        );
    }

    #[test]
    fn edge_sample_changes_when_content_changes() {
        // Up to 2 x SAMPLE_EDGE bytes the two edge samples cover the whole
        // content, so a same-length in-place rewrite is caught deterministically.
        // Above that the gap between the two samples stays invisible (known
        // limit of the cheap edge approach)
        let old: Vec<u8> = (0..8 * 1024usize).map(|i| (i % 251) as u8).collect();
        let mut new = old.clone();
        new[4096] ^= 0xFF;
        assert_eq!(old.len(), new.len());
        assert_ne!(sample_from_bytes(&old), sample_from_bytes(&new));
    }

    #[test]
    fn edge_sample_is_stable_for_identical_content() {
        let content: Vec<u8> = (0..2048usize).map(|i| (i % 251) as u8).collect();
        assert_eq!(
            sample_from_bytes(&content.clone()),
            sample_from_bytes(&content)
        );
    }

    #[test]
    fn edge_sample_covers_small_files_entirely() {
        let a = b"v1".to_vec();
        let b = b"v2".to_vec();
        assert_eq!(a.len(), b.len());
        assert_ne!(sample_from_bytes(&a), sample_from_bytes(&b));
    }

    #[test]
    fn edge_sample_matches_between_bytes_and_disk() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("img.png");
        let content: Vec<u8> = (0..16 * 1024usize).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &content).unwrap();
        let len = std::fs::metadata(&path).unwrap().len();
        assert_eq!(
            sample_from_file(&path, len).unwrap(),
            sample_from_bytes(&content)
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_outside_project_or_package_root_is_rejected() {
        use std::os::unix::fs::symlink;

        let outer = tempdir().unwrap();
        let secret = outer.path().join("secret.txt");
        std::fs::write(&secret, b"top-secret").unwrap();

        let project = outer.path().join("project");
        std::fs::create_dir_all(project.join("sub")).unwrap();
        std::fs::write(project.join("normal.txt"), b"ok").unwrap();
        std::fs::write(project.join("sub").join("nested.txt"), b"nested").unwrap();
        symlink(&secret, project.join("escape_file.txt")).unwrap();
        symlink(outer.path(), project.join("escape_dir")).unwrap();
        symlink(
            project.join("sub").join("nested.txt"),
            project.join("in_root_link.txt"),
        )
        .unwrap();

        // Reach the project root itself through a symlink.
        let project_link = outer.path().join("project_link");
        symlink(&project, &project_link).unwrap();

        let (world, _cache, data) = package_world(&project_link);

        // Normal file, file in subdirectory, and in-project symlink all work,
        // even when the project root is reached via a symlink.
        assert_eq!(
            &world.file(project_file_id("normal.txt")).unwrap()[..],
            b"ok"
        );
        assert_eq!(
            &world.file(project_file_id("sub/nested.txt")).unwrap()[..],
            b"nested"
        );
        assert_eq!(
            &world.file(project_file_id("in_root_link.txt")).unwrap()[..],
            b"nested"
        );

        // Missing file still reports NotFound rather than AccessDenied.
        assert!(matches!(
            world.file(project_file_id("does_not_exist.txt")),
            Err(FileError::NotFound(_))
        ));

        // Symlinks escaping the project root are denied.
        assert_eq!(
            world.file(project_file_id("escape_file.txt")),
            Err(FileError::AccessDenied)
        );
        assert_eq!(
            world.file(project_file_id("escape_dir/secret.txt")),
            Err(FileError::AccessDenied)
        );

        // Same containment for package directories.
        let spec: PackageSpec = "@local/pkg:1.0.0".parse().unwrap();
        let pkg_dir = data.join("local").join("pkg").join("1.0.0");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(pkg_dir.join("typst.toml"), b"[package]\nname = \"pkg\"\n").unwrap();
        std::fs::write(pkg_dir.join("lib.typ"), b"#let x = 1").unwrap();
        symlink(&secret, pkg_dir.join("leak.txt")).unwrap();

        let pkg_file = |rel: &str| {
            RootedPath::new(
                VirtualRoot::Package(spec.clone()),
                VirtualPath::new(rel).unwrap(),
            )
            .intern()
        };
        assert_eq!(&world.file(pkg_file("lib.typ")).unwrap()[..], b"#let x = 1");
        assert_eq!(
            world.file(pkg_file("leak.txt")),
            Err(FileError::AccessDenied)
        );
    }

    #[test]
    fn decode_package_archive_enforces_compressed_and_decompressed_caps() {
        let valid_tar = test_archive("1.0.0");
        // Wrap valid_tar in a minimal RFC 1952 stored-deflate gzip stream.
        let gzip_store = |payload: &[u8]| -> Vec<u8> {
            assert!(payload.len() <= u16::MAX as usize);
            let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0, 0xff];
            out.push(0x01); // BFINAL=1, BTYPE=00 (stored)
            let len = payload.len() as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(payload);
            // CRC32 + ISIZE
            let mut crc: u32 = 0xffff_ffff;
            for &b in payload {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = if crc & 1 != 0 {
                        (crc >> 1) ^ 0xedb8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            out.extend_from_slice(&(!crc).to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out
        };

        let gz = gzip_store(&valid_tar);
        let decoded = decode_package_archive(
            std::io::Cursor::new(&gz),
            MAX_COMPRESSED_ARCHIVE_SIZE,
            MAX_DECOMPRESSED_ARCHIVE_SIZE,
        )
        .unwrap();
        assert_eq!(decoded, valid_tar);

        // Compressed cap exceeded.
        let err = decode_package_archive(std::io::Cursor::new(&gz), gz.len() - 1, 1024 * 1024)
            .unwrap_err();
        assert!(
            matches!(err, PackageError::MalformedArchive(_)),
            "got {err:?}"
        );

        // Decompressed cap exceeded (gzip bomb).
        let err = decode_package_archive(
            std::io::Cursor::new(&gz),
            MAX_COMPRESSED_ARCHIVE_SIZE,
            valid_tar.len() - 1,
        )
        .unwrap_err();
        assert!(
            matches!(err, PackageError::MalformedArchive(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn same_length_middle_edit_with_unchanged_mtime_is_re_read() {
        let dir = tempdir().unwrap();
        let (mut world, path) = test_world(dir.path());
        // 32 KB file: well above 2 * SAMPLE_EDGE (8 KB), so the middle is
        // outside the 4 KB head/tail edges.
        let mut content = vec![b'a'; 32 * 1024];
        std::fs::write(&path, &content).unwrap();
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        let id = project_file_id("img.png");

        let first = world.file(id).unwrap();
        assert_eq!(first[16 * 1024], b'a');

        // Edit in the middle while keeping the exact same length and mtime.
        content[16 * 1024] = b'Z';
        std::fs::write(&path, &content).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();

        world.begin_compile();
        let second = world.file(id).unwrap();
        assert_eq!(
            second[16 * 1024],
            b'Z',
            "same-length middle edit with unchanged mtime must not be served stale"
        );
    }

    #[test]
    fn the_http_client_times_each_step_and_trusts_the_system_certificates() {
        let agent = http_agent();
        let timeouts = agent.config().timeouts();
        assert_eq!(timeouts.connect, Some(CONNECT_TIMEOUT));
        assert_eq!(timeouts.recv_response, Some(RESPONSE_TIMEOUT));
        assert_eq!(timeouts.recv_body, Some(BODY_TIMEOUT));
        // No budget for the whole request: a slow download may take long.
        assert_eq!(timeouts.global, None);
        assert!(matches!(
            agent.config().tls_config().root_certs(),
            ureq::tls::RootCerts::PlatformVerifier
        ));
    }

    fn spec(text: &str) -> PackageSpec {
        text.parse().unwrap()
    }

    #[test]
    fn a_failed_download_is_remembered_for_a_while() {
        let package = spec("@preview/remembered-failure:1.0.0");
        let start = Instant::now();
        let failed: PackageResult<()> = Err(PackageError::NotFound(package.clone()));
        remember_download(&package, &failed, start);
        let later = |secs| start + Duration::from_secs(secs);
        assert_eq!(
            recent_failure(&package, later(30)),
            Some(PackageError::NotFound(package.clone()))
        );
        assert_eq!(recent_failure(&package, later(61)), None);
        // A success forgets it.
        remember_download(&package, &failed, start);
        remember_download(&package, &Ok(()), start);
        assert_eq!(recent_failure(&package, later(1)), None);
    }

    /// A registry on localhost answering 404 to every request, and the number
    /// of requests it got.
    fn missing_registry() -> (String, Arc<AtomicU64>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicU64::new(0));
        let counter = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => request.extend_from_slice(&buffer[..read]),
                    }
                }
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        (format!("http://{address}"), requests)
    }

    #[test]
    fn a_missing_package_is_asked_for_once_a_minute() {
        let dir = tempdir().unwrap();
        let (mut world, _, _) = package_world(dir.path());
        let (registry, requests) = missing_registry();
        world.registry = registry;
        let package = spec("@preview/no-such-package-here:1.0.0");
        let id = RootedPath::new(
            VirtualRoot::Package(package.clone()),
            VirtualPath::new("lib.typ").unwrap(),
        )
        .intern();

        for _ in 0..3 {
            world.begin_compile();
            let error = world.source(id).unwrap_err();
            assert_eq!(
                error,
                FileError::Package(PackageError::NotFound(package.clone()))
            );
        }
        // 404 is not retried, and the next compilations reuse the answer.
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn completion_gets_the_project_files() {
        let dir = tempdir().unwrap();
        for file in [
            "main.typ",
            "chapters/intro.typ",
            "img/photo.png",
            "img/.thumb.png",
            ".git/config.png",
            "node_modules/x/y.png",
            "target/out.png",
        ] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        let (world, _) = test_world(dir.path());
        let mut files: Vec<String> = typst_ide::IdeWorld::files(&world)
            .into_iter()
            .filter_map(project_path_of)
            .collect();
        files.sort();
        assert_eq!(files, ["chapters/intro.typ", "img/photo.png", "main.typ"]);
    }

    #[test]
    fn completion_gets_universe_and_local_packages() {
        let dir = tempdir().unwrap();
        let (mut world, cache, data) = package_world(dir.path());
        for (root, package, manifest) in [
            (&data, "local/mylib/0.1.0", true),
            (&cache, "preview/cetz/0.4.0", true),
            (&cache, "preview/offline/2.0.0", true),
            (&cache, "preview/broken/1.0.0", false),
            (&cache, "preview/odd/not-a-version", true),
        ] {
            let path = root.join(package);
            std::fs::create_dir_all(&path).unwrap();
            if manifest {
                std::fs::write(path.join("typst.toml"), "").unwrap();
            }
        }
        let requests = Arc::new(AtomicU64::new(0));
        let counter = requests.clone();
        set_universe_request(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let drawing = Some(EcoString::from("Drawing"));
        set_universe_packages(
            vec![
                (spec("@preview/cetz:0.4.0"), drawing.clone()),
                (spec("@preview/cetz:0.3.0"), drawing.clone()),
            ],
            false,
        );

        world.begin_compile();
        let mut packages: Vec<(String, Option<EcoString>)> = typst_ide::IdeWorld::packages(&world)
            .iter()
            .map(|(spec, description)| (spec.to_string(), description.clone()))
            .collect();
        packages.sort();
        assert_eq!(
            packages,
            [
                ("@local/mylib:0.1.0".to_owned(), None),
                ("@preview/cetz:0.3.0".to_owned(), drawing.clone()),
                ("@preview/cetz:0.4.0".to_owned(), drawing.clone()),
                ("@preview/offline:2.0.0".to_owned(), None),
            ]
        );
        // The list is old: a newer one is asked for, once per compilation.
        typst_ide::IdeWorld::packages(&world);
        assert_eq!(requests.load(Ordering::SeqCst), 1);

        set_universe_packages(vec![(spec("@preview/cetz:0.4.0"), drawing)], true);
        world.begin_compile();
        assert_eq!(typst_ide::IdeWorld::packages(&world).len(), 3);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }
}
