//! Packages: found where the Typst CLI puts them, or downloaded from Typst
//! Universe, with progress events.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use typst::diag::{PackageError, PackageResult, eco_format};
use typst::syntax::package::{PackageSpec, PackageVersion};

use crate::ProjectWorld;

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
pub(crate) static FAILED_DOWNLOADS: LazyLock<Mutex<HashMap<PackageSpec, (Instant, PackageError)>>> =
    LazyLock::new(Default::default);

/// How the download of `package` failed less than [`RETRY_FAILED_AFTER`]
/// before `now`, if it did.
pub(crate) fn recent_failure(package: &PackageSpec, now: Instant) -> Option<PackageError> {
    let failures = FAILED_DOWNLOADS.lock().unwrap_or_else(|p| p.into_inner());
    failures
        .get(package)
        .filter(|(at, _)| now.saturating_duration_since(*at) < RETRY_FAILED_AFTER)
        .map(|(_, error)| error.clone())
}

/// Remembers how the download of `package` ended at `now`.
pub(crate) fn remember_download<T>(package: &PackageSpec, result: &PackageResult<T>, now: Instant) {
    let mut failures = FAILED_DOWNLOADS.lock().unwrap_or_else(|p| p.into_inner());
    match result {
        Ok(_) => failures.remove(package),
        Err(error) => failures.insert(package.clone(), (now, error.clone())),
    };
}

/// Maximum size of a downloaded compressed package archive (50 MB).
pub(crate) const MAX_COMPRESSED_ARCHIVE_SIZE: usize = 50 * 1024 * 1024;

/// Maximum size of a decompressed package archive (200 MB), guarding against
/// gzip bombs before extracting to disk.
pub(crate) const MAX_DECOMPRESSED_ARCHIVE_SIZE: usize = 200 * 1024 * 1024;

/// The namespace served by Typst Universe, the only one that can be downloaded.
/// Every other namespace (notably `local`) has to be installed on disk.
pub(crate) const PREVIEW_NAMESPACE: &str = "preview";

/// Serializes package downloads across the whole process, so that concurrent
/// compilations don't download and unpack the same package twice.
///
/// Held only inside `download_package`, i.e. only for the network round-trip
/// and the extraction, never during compilation. A poisoned lock (a panicking
/// download) is recovered instead of being propagated to unrelated threads.
pub(crate) static PACKAGE_DOWNLOAD_LOCK: Mutex<()> = Mutex::new(());

/// Sequence number that makes temporary package directories unique within a
/// process (combined with the process id, see [`TempPackageDir`]).
pub(crate) static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Step of a package download from Typst Universe, reported to the observer
/// set with [`set_download_observer`] or [`WorldBuilder::on_download`].
///
/// [`WorldBuilder::on_download`]: crate::WorldBuilder::on_download
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadEvent {
    /// The download starts (the package is not on disk yet).
    Started {
        /// The package, as `@preview/name:version`.
        package: String,
    },
    /// Part of the compressed archive arrived. Sent at most every
    /// [`PROGRESS_STEP`] bytes, and once at the end.
    Progress {
        /// The package, as `@preview/name:version`.
        package: String,
        /// Compressed bytes received so far.
        received: u64,
        /// Size of the archive, when the server gave it.
        total: Option<u64>,
    },
    /// The download ended.
    Finished {
        /// The package, as `@preview/name:version`.
        package: String,
        /// Whether the package was installed.
        ok: bool,
    },
}

/// A function told about package downloads.
pub(crate) type DownloadObserver = dyn Fn(&DownloadEvent) + Send + Sync;

static DOWNLOAD_OBSERVER: OnceLock<Box<DownloadObserver>> = OnceLock::new();

/// Sets the function told about every package download of the process, so
/// that an interface can show it: a first download blocks the compilation
/// for as long as it takes (up to [`BODY_TIMEOUT`] once started). Only the first
/// call counts. The observer runs on the compiling thread and must be quick.
pub fn set_download_observer(observer: impl Fn(&DownloadEvent) + Send + Sync + 'static) {
    let _ = DOWNLOAD_OBSERVER.set(Box::new(observer));
}

/// Tells the observer of `world`, else the process-wide one, about `event`.
pub(crate) fn report(world: &ProjectWorld, event: DownloadEvent) {
    let observer = world
        .observer
        .as_deref()
        .or_else(|| DOWNLOAD_OBSERVER.get().map(|o| &**o));
    if let Some(observer) = observer {
        observer(&event);
    }
}

/// A progress event is sent each time this many more bytes arrived.
pub const PROGRESS_STEP: u64 = 64 * 1024;

/// Wraps the response body to report the bytes read through `on_progress`,
/// every [`PROGRESS_STEP`] bytes and once at the end.
pub(crate) struct ProgressReader<R, F> {
    pub(crate) inner: R,
    pub(crate) received: u64,
    pub(crate) reported: u64,
    pub(crate) on_progress: F,
}

impl<R: Read, F: FnMut(u64)> ProgressReader<R, F> {
    pub(crate) fn new(inner: R, on_progress: F) -> Self {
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
pub(crate) struct DownloadReport<'a> {
    pub(crate) world: &'a ProjectWorld,
    pub(crate) package: String,
    pub(crate) ok: bool,
}

impl<'a> DownloadReport<'a> {
    pub(crate) fn start(world: &'a ProjectWorld, package: String) -> Self {
        report(
            world,
            DownloadEvent::Started {
                package: package.clone(),
            },
        );
        Self {
            world,
            package,
            ok: false,
        }
    }
}

impl Drop for DownloadReport<'_> {
    fn drop(&mut self) {
        report(
            self.world,
            DownloadEvent::Finished {
                package: std::mem::take(&mut self.package),
                ok: self.ok,
            },
        );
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

/// Packages installed in `dir` (`namespace/name/version`), for which `valid`
/// holds.
pub(crate) fn packages_in(dir: &Path, valid: fn(&Path) -> bool) -> Vec<PackageSpec> {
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

impl ProjectWorld {
    /// Locates the package on disk and returns the system path of the unpacked
    /// package, downloading it from Typst Universe if it is a `preview` package
    /// that is not available locally yet.
    ///
    /// Resolution order follows the Typst CLI / `typst-kit`: the package data
    /// directory (manually installed packages, including `@local/...`), then the
    /// package cache directory (packages fetched earlier by us or by Typst
    /// itself), then the network for `preview` packages only.
    pub(crate) fn download_package(&self, package: &PackageSpec) -> PackageResult<PathBuf> {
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
        if self.offline {
            return Err(PackageError::NetworkFailed(Some(
                "offline, and the package is not on this computer".into(),
            )));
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
    pub(crate) fn fetch_package(&self, package: &PackageSpec) -> PackageResult<PathBuf> {
        let mut download = DownloadReport::start(self, package.to_string());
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
            report(
                self,
                DownloadEvent::Progress {
                    package: name.clone(),
                    received,
                    total,
                },
            )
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
    pub(crate) fn install_archive(
        &self,
        package: &PackageSpec,
        raw_archive: &[u8],
    ) -> PackageResult<PathBuf> {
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

/// Runs `f` a second time when its first error is `transient`.
pub(crate) fn retry<T, E>(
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
pub(crate) fn is_transient(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::StatusCode(status) => *status >= 500 || *status == 429,
        ureq::Error::Io(_) | ureq::Error::ConnectionFailed => true,
        _ => false,
    }
}

/// Reads a compressed package archive with a bounded byte limit and decompresses
/// it with an explicit output limit so a malformed or hostile response cannot
/// exhaust memory.
pub(crate) fn decode_package_archive(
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
pub(crate) fn is_cached(path: &Path) -> bool {
    path.join(".ok").is_file() || is_installed(path)
}

/// Whether the directory holds an installed package, i.e. a `typst.toml`
/// manifest file. This is the only validity check used for the package data
/// directory (manually installed packages have no `.ok` marker).
pub(crate) fn is_installed(path: &Path) -> bool {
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
pub(crate) struct TempPackageDir(PathBuf);

impl TempPackageDir {
    /// Creates `<parent>/.<version>.<pid>.<seq>.tmp`.
    pub(crate) fn create(parent: &Path, version: &PackageVersion) -> std::io::Result<Self> {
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

    pub(crate) fn path(&self) -> &Path {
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
