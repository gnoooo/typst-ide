use std::collections::HashMap;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use typst::diag::{eco_format, FileError, FileResult, PackageError, PackageResult};
use typst::foundations::{Bytes, Datetime};
use typst::syntax::package::{PackageSpec, PackageVersion};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt};
use typst_kit::fonts::FontStore;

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

/// End-to-end timeout for a single package download: from the DNS lookup up to
/// the last byte of the response body (ureq's `timeout_global`).
///
/// Without a bounded timeout, a stalled connection blocks the thread inside
/// `file()`; preview, PDF export and click-to-jump all wait for that lock and
/// the whole app freezes indefinitely.
const PACKAGE_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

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

/// Main interface that determines the environment for Typst.
pub struct TypstWrapperWorld {
    /// Root path to which files will be resolved.
    root: PathBuf,

    /// The content of a source.
    source: Source,

    /// Another project file open in the editor, served from its unsaved
    /// editor content instead of the disk (see [`Self::set_overlay`]).
    overlay: Option<Source>,

    /// The standard library.
    library: LazyHash<Library>,

    /// Font store (book + lazy-loaded font data).
    font_store: Arc<FontStore>,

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

    /// Time of the current compilation, with the local UTC offset, so that
    /// `datetime.today()` is the user's date and not the UTC one.
    now: chrono::DateTime<chrono::FixedOffset>,

    /// Compilation generation, bumped by [`Self::begin_compile`] (and thus by
    /// [`Self::reset_source`]) before every compilation. A cached file is
    /// checked against the disk at most once per generation: comemo queries
    /// `file()`/`source()` many times during one compilation, and each query
    /// used to `stat` + open + read the file.
    generation: u64,

    /// Number of `resolve_path` calls, to check that the cache spares them.
    #[cfg(test)]
    resolve_calls: AtomicU64,
}

impl TypstWrapperWorld {
    pub fn new(root: String, source: String) -> Self {
        let root = PathBuf::from(root);
        let font_store = get_fonts();

        Self {
            library: LazyHash::new(Library::default()),
            root,
            font_store: font_store.clone(),
            source: Source::detached(source),
            overlay: None,
            now: local_now(),
            package_cache: package_cache_dir(),
            package_data: package_data_dir(),
            // A bounded global timeout keeps a stalled download from freezing
            // the app (see `PACKAGE_DOWNLOAD_TIMEOUT`).
            http: ureq::Agent::new_with_config(
                ureq::Agent::config_builder()
                    .timeout_global(Some(PACKAGE_DOWNLOAD_TIMEOUT))
                    .build(),
            ),
            files: Arc::new(Mutex::new(HashMap::new())),
            generation: 0,
            #[cfg(test)]
            resolve_calls: AtomicU64::new(0),
        }
    }

    /// Starts a new compilation: cached files will be checked against the disk
    /// again (once each) the next time Typst asks for them.
    pub fn begin_compile(&mut self) {
        self.generation = self.generation.wrapping_add(1);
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
    }

    /// Removes a single project file from the cache so the next access re-reads
    /// it from disk. Paths outside the project root are ignored.
    pub fn reset_file(&mut self, path: &Path) {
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
}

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

impl TypstWrapperWorld {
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
            if let Some(entry) = files.get_mut(&id) {
                if entry.checked == generation {
                    return f(entry);
                }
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

        f(files
            .get_mut(&id)
            .expect("entry was just validated or inserted"))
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

        eprintln!("downloading {package}");
        let url = format!(
            "https://packages.typst.org/{}/{}-{}.tar.gz",
            package.namespace, package.name, package.version,
        );

        let response = retry(|| {
            let response = self
                .http
                .get(&url)
                .call()
                .map_err(|error| eco_format!("{error}"))?;

            let status = response.status();
            if !http_successful(status.into()) {
                return Err(eco_format!(
                    "response returned unsuccessful status code {status}",
                ));
            }

            Ok(response)
        })
        .map_err(|error| PackageError::NetworkFailed(Some(error)))?;

        let raw_archive = decode_package_archive(
            response.into_body().into_reader(),
            MAX_COMPRESSED_ARCHIVE_SIZE,
            MAX_DECOMPRESSED_ARCHIVE_SIZE,
        )?;

        self.install_archive(package, &raw_archive)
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

/// This is the interface we have to implement such that `typst` can compile it.
///
/// I have tried to keep it as minimal as possible
impl typst_ide::IdeWorld for TypstWrapperWorld {
    fn upcast(&self) -> &dyn typst::World {
        self
    }
}

impl typst::World for TypstWrapperWorld {
    /// Standard library.
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    /// Metadata about all known Books.
    fn book(&self) -> &LazyHash<FontBook> {
        self.font_store.book()
    }

    /// Accessing the main source file.
    fn main(&self) -> FileId {
        self.source.id()
    }

    /// Accessing a specified source file (based on `FileId`).
    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.source.id() {
            Ok(self.source.clone())
        } else if let Some(overlay) = self.overlay.as_ref().filter(|o| o.id() == id) {
            Ok(overlay.clone())
        } else {
            self.file_source(id)
        }
    }

    /// Accessing a specified file (non-file).
    /// The main file and the overlaid file are served from the editor content,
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

    /// Accessing a specified font per index of font book.
    fn font(&self, id: usize) -> Option<Font> {
        self.font_store.font(id)
    }

    /// Get the current date.
    ///
    /// Optionally, a timezone offset is given.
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

fn retry<T, E>(mut f: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    if let Ok(ok) = f() {
        Ok(ok)
    } else {
        f()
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

fn http_successful(status: u16) -> bool {
    // 2XX
    status / 100 == 2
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
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("failed to clear {}: {error}", self.0.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::tempdir;
    use typst::syntax::{RootedPath, VirtualPath, VirtualRoot};
    use typst::World;

    fn project_file_id(rel: &str) -> FileId {
        RootedPath::new(VirtualRoot::Project, VirtualPath::new(rel).unwrap()).intern()
    }

    /// A world whose package directories point into `dir`, so no test ever
    /// reads (or downloads into) the real `~/.cache/typst` or `~/.local/share/typst`.
    fn world_with_package_dirs(
        dir: &std::path::Path,
        package_cache: &std::path::Path,
        package_data: Option<&std::path::Path>,
    ) -> TypstWrapperWorld {
        let mut world = TypstWrapperWorld::new(dir.to_string_lossy().to_string(), "= test".into());
        world.package_cache = package_cache.to_path_buf();
        world.package_data = package_data.map(Path::to_path_buf);
        world
    }

    /// A hermetic world plus the package cache/data directories it uses.
    fn package_world(dir: &std::path::Path) -> (TypstWrapperWorld, PathBuf, PathBuf) {
        let cache = dir.join("cache").join("typst").join("packages");
        let data = dir.join("data").join("typst").join("packages");
        let world = world_with_package_dirs(dir, &cache, Some(&data));
        (world, cache, data)
    }

    fn test_world(dir: &std::path::Path) -> (TypstWrapperWorld, PathBuf) {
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
        let calls = |world: &TypstWrapperWorld| world.resolve_calls.load(Ordering::Relaxed);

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
    fn http_agent_has_a_bounded_global_timeout() {
        let dir = tempdir().unwrap();
        let (world, _, _) = package_world(dir.path());
        assert_eq!(
            world.http.config().timeouts().global,
            Some(PACKAGE_DOWNLOAD_TIMEOUT),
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
}
