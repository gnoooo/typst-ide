//! [`ProjectWorld`], its options ([`WorldBuilder`]) and the `World` and
//! `IdeWorld` implementations.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

use typst::diag::FileResult;
use typst::foundations::{Bytes, Datetime, Dict, IntoValue, Str};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt};

use crate::files::{FileEntry, MAX_UNUSED_COMPILES, project_file_id, project_files};
use crate::fonts::{FontOptions, Fonts, is_font_file};
use crate::packages::{
    DownloadEvent, DownloadObserver, http_agent, is_cached, is_installed, package_cache_dir,
    package_data_dir, packages_in,
};
use crate::universe::{self, PackageEntry};

/// Where `@preview` packages are downloaded from by default.
pub const DEFAULT_REGISTRY: &str = "https://packages.typst.org";

/// The world of one project folder, kept between compilations (see the
/// crate documentation). Made with [`ProjectWorld::new`], or with
/// [`ProjectWorld::builder`] to choose its options.
pub struct ProjectWorld {
    /// Root path to which files will be resolved.
    pub(crate) root: PathBuf,

    /// The content of a source.
    pub(crate) source: Source,

    /// Another project file open in the editor, served from its unsaved
    /// editor content instead of the disk (see [`Self::set_overlay`]).
    pub(crate) overlay: Option<Source>,

    /// The standard library, with the `sys.inputs` of the world.
    pub(crate) library: LazyHash<Library>,

    /// System and embedded fonts, plus the fonts of the project folder.
    pub(crate) fonts: Fonts,

    /// Map of all known files.
    pub(crate) files: Arc<Mutex<HashMap<FileId, FileEntry>>>,

    /// Package cache directory in Typst's standard layout (e.g.
    /// `~/.cache/typst/packages`), where packages are downloaded to.
    pub(crate) package_cache: PathBuf,

    /// Package data directory in Typst's standard layout (e.g.
    /// `~/.local/share/typst/packages`), where manually installed packages
    /// (including `@local/...`) live. `None` if the platform has no data dir.
    pub(crate) package_data: Option<PathBuf>,

    /// http agent to download packages.
    pub(crate) http: ureq::Agent,

    /// Where packages are downloaded from.
    pub(crate) registry: String,

    /// Packages are never downloaded (see [`WorldBuilder::offline`]).
    pub(crate) offline: bool,

    /// Told about the package downloads of this world, instead of the
    /// process-wide observer (see [`WorldBuilder::on_download`]).
    pub(crate) observer: Option<Arc<DownloadObserver>>,

    /// Time of the current compilation, with the local UTC offset, so that
    /// `datetime.today()` is the user's date and not the UTC one.
    pub(crate) now: chrono::DateTime<chrono::FixedOffset>,

    /// The time every compilation uses, when it is fixed (see
    /// [`WorldBuilder::creation_timestamp`]).
    pub(crate) fixed_now: Option<chrono::DateTime<chrono::FixedOffset>>,

    /// Compilation generation, bumped by [`Self::begin_compile`] (and thus by
    /// [`Self::reset_source`]) before every compilation. A cached file is
    /// checked against the disk at most once per generation: comemo queries
    /// `file()`/`source()` many times during one compilation, and each query
    /// used to `stat` + open + read the file.
    pub(crate) generation: u64,

    /// Number of real compilations, counted by [`Self::evict_unused_files`].
    /// Unlike `generation`, completion and hover requests do not bump it.
    pub(crate) compiles: u64,

    /// Packages the completion of imports proposes, gathered at the first
    /// request of a compilation (see `IdeWorld::packages`).
    pub(crate) packages: OnceLock<Vec<PackageEntry>>,

    /// Number of `resolve_path` calls, to check that the cache spares them.
    #[cfg(test)]
    pub(crate) resolve_calls: AtomicU64,
}

/// The options of a [`ProjectWorld`], from [`ProjectWorld::builder`]. Each
/// one left alone keeps the value [`ProjectWorld::new`] uses.
///
/// ```no_run
/// use typst_ide_world::ProjectWorld;
///
/// let world = ProjectWorld::builder("/path/to/project")
///     .system_fonts(false)
///     .font_dir("/path/to/fonts")
///     .input("version", "1.2")
///     .creation_timestamp(1_700_000_000)
///     .offline(true)
///     .build();
/// ```
#[must_use]
pub struct WorldBuilder {
    root: PathBuf,
    fonts: FontOptions,
    project_fonts: bool,
    package_cache: PathBuf,
    package_data: Option<PathBuf>,
    registry: String,
    offline: bool,
    inputs: Dict,
    timestamp: Option<i64>,
    observer: Option<Arc<DownloadObserver>>,
}

impl WorldBuilder {
    /// Whether the fonts installed on the system are used (yes by default).
    /// They are searched once per process.
    pub fn system_fonts(mut self, enabled: bool) -> Self {
        self.fonts.system = enabled;
        self
    }

    /// Whether the fonts that come with Typst (Libertinus Serif, New
    /// Computer Modern, DejaVu Sans Mono...) are used (yes by default). Needs
    /// the `embedded-fonts` feature, on by default.
    pub fn embedded_fonts(mut self, enabled: bool) -> Self {
        self.fonts.embedded = enabled;
        self
    }

    /// Adds a folder whose font files are used, before the system and
    /// embedded fonts, like `--font-path` of the Typst CLI.
    pub fn font_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.fonts.dirs.push(dir.into());
        self
    }

    /// Whether the font files of the project folder are used, before every
    /// other font (no by default, see [`ProjectWorld::load_project_fonts`]).
    pub fn project_fonts(mut self, enabled: bool) -> Self {
        self.project_fonts = enabled;
        self
    }

    /// Where downloaded packages are kept (by default Typst's own cache,
    /// shared with the Typst CLI, see [`package_cache_dir`]).
    pub fn package_cache_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.package_cache = dir.into();
        self
    }

    /// Where installed packages (`@local` and others) are looked for (by
    /// default Typst's own data folder, see [`package_data_dir`]), or
    /// nowhere with `None`.
    pub fn package_data_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.package_data = dir;
        self
    }

    /// Where `@preview` packages are downloaded from (by default
    /// [`DEFAULT_REGISTRY`]): `{registry}/preview/{name}-{version}.tar.gz`.
    pub fn registry(mut self, url: impl Into<String>) -> Self {
        self.registry = url.into().trim_end_matches('/').to_owned();
        self
    }

    /// Never downloads a package (no by default): only the packages already
    /// on the computer are found, and the completion of imports does not ask
    /// for the Typst Universe list.
    pub fn offline(mut self, offline: bool) -> Self {
        self.offline = offline;
        self
    }

    /// Adds `key` to `sys.inputs`, like `--input key=value` of the Typst CLI.
    pub fn input(mut self, key: impl Into<Str>, value: impl Into<Str>) -> Self {
        self.inputs.insert(key.into(), value.into().into_value());
        self
    }

    /// Fixes the time of every compilation (Unix time, in seconds):
    /// `datetime.today()` gives its date in UTC, for reproducible documents,
    /// like `--creation-timestamp` of the Typst CLI. By default it is the
    /// local time of each compilation.
    pub fn creation_timestamp(mut self, seconds: i64) -> Self {
        self.timestamp = Some(seconds);
        self
    }

    /// Tells `observer` about the package downloads of this world, instead
    /// of the process-wide observer (see [`set_download_observer`]). It runs
    /// on the compiling thread and must be quick.
    ///
    /// [`set_download_observer`]: crate::set_download_observer
    pub fn on_download(
        mut self,
        observer: impl Fn(&DownloadEvent) + Send + Sync + 'static,
    ) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }

    /// The world.
    pub fn build(self) -> ProjectWorld {
        let fixed_now = self.timestamp.map(|seconds| {
            chrono::DateTime::from_timestamp(seconds, 0)
                .unwrap_or_default()
                .fixed_offset()
        });
        let library = if self.inputs.is_empty() {
            Library::default()
        } else {
            Library::builder().with_inputs(self.inputs).build()
        };
        let mut world = ProjectWorld {
            library: LazyHash::new(library),
            root: self.root,
            fonts: Fonts::new(self.fonts.store()),
            source: Source::detached(String::new()),
            overlay: None,
            now: fixed_now.unwrap_or_else(local_now),
            fixed_now,
            package_cache: self.package_cache,
            package_data: self.package_data,
            http: http_agent(),
            registry: self.registry,
            offline: self.offline,
            observer: self.observer,
            files: Arc::new(Mutex::new(HashMap::new())),
            generation: 0,
            compiles: 0,
            packages: OnceLock::new(),
            #[cfg(test)]
            resolve_calls: AtomicU64::new(0),
        };
        if self.project_fonts {
            world.load_project_fonts();
        }
        world
    }
}

impl ProjectWorld {
    /// A world for the project folder `root`, with the default options,
    /// whose main file holds `source` until [`Self::set_main`] names it.
    pub fn new(root: impl Into<PathBuf>, source: impl Into<String>) -> Self {
        let mut world = Self::builder(root).build();
        world.source = Source::detached(source.into());
        world
    }

    /// The options of a world for the project folder `root`.
    pub fn builder(root: impl Into<PathBuf>) -> WorldBuilder {
        WorldBuilder {
            root: root.into(),
            fonts: FontOptions::default(),
            project_fonts: false,
            package_cache: package_cache_dir(),
            package_data: package_data_dir(),
            registry: DEFAULT_REGISTRY.to_owned(),
            offline: false,
            inputs: Dict::new(),
            timestamp: None,
            observer: None,
        }
    }

    /// The project folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Time of the compilation, fixed or local.
    fn refresh_now(&mut self) {
        self.now = self.fixed_now.unwrap_or_else(local_now);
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
        self.refresh_now();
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
        self.refresh_now();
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

/// Completion and tooltips (`typst-ide`) use the same world as compilation.
impl typst_ide::IdeWorld for ProjectWorld {
    fn upcast(&self) -> &dyn typst::World {
        self
    }

    /// The packages of Typst Universe (see [`universe::set_packages`]), and
    /// the ones on this computer: installed in the data directory
    /// (`@local`...) or downloaded to the cache, so that completion still
    /// works offline.
    fn packages(&self) -> &[PackageEntry] {
        self.packages.get_or_init(|| {
            let universe = universe::completion_packages(!self.offline);
            let mut packages: Vec<PackageEntry> = universe.as_deref().unwrap_or_default().to_vec();
            let mut known: std::collections::HashSet<typst::syntax::package::PackageSpec> =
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
pub(crate) fn local_now() -> chrono::DateTime<chrono::FixedOffset> {
    chrono::Local::now().fixed_offset()
}

/// Date of `now`, in its own (local) offset when `offset` is `None`, like the
/// Typst CLI, or at the given UTC offset otherwise.
pub(crate) fn today_at(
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
