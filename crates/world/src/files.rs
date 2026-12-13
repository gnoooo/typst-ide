//! Project files: their ids, the cache that serves them, and the walk of the
//! project folder.

use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use typst::diag::{FileError, FileResult};
use typst::foundations::Bytes;
use typst::syntax::{FileId, RootedPath, Source, VirtualPath};

use crate::ProjectWorld;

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
pub(crate) struct FileEntry {
    pub(crate) bytes: Bytes,
    /// Parsed source, kept across compilations so an unchanged imported or
    /// included `.typ` file is not re-parsed (and re-hashed) on every keystroke.
    pub(crate) source: Option<Source>,
    /// The bytes were re-read from disk since `source` was parsed: the next
    /// `source()` call updates it in place with `Source::replace`, which
    /// reparses incrementally and keeps the `FileId` stable for comemo.
    pub(crate) source_stale: bool,
    /// `(len, mtime, edge sample hash)` of the file when it was read from disk.
    /// Used to detect files modified externally (scripts, other editors) while
    /// they are cached, so the persistent world never serves stale content.
    /// The sample hash matters on filesystems with coarse mtime resolution,
    /// where a same-length rewrite can keep `(len, mtime)` identical.
    pub(crate) fingerprint: Option<(u64, Option<SystemTime>, u64)>,
    /// Generation in which the entry was last validated against the disk.
    pub(crate) checked: u64,
    /// Value of `ProjectWorld::compiles` when the entry was last asked for.
    pub(crate) used: u64,
}

/// A cached file unused for more compilations than this is dropped (see
/// [`ProjectWorld::evict_unused_files`]).
pub(crate) const MAX_UNUSED_COMPILES: u64 = 30;

/// Files up to this size (64 KB, every realistic `.typ` source and small
/// assets) are hashed in full, so a same-length edit in the middle with an
/// unchanged mtime is still caught. Larger files (images, fonts, data) hash
/// only their edges: re-reading them whole on every compilation would cost
/// far more than the case it guards against.
pub(crate) const FULL_HASH_MAX_SIZE: usize = 64 * 1024;

/// Size of the content edges hashed into the fingerprint of larger files
/// (first and last `SAMPLE_EDGE` bytes, 8 KB read at cache-check time).
/// A rewrite entirely in the middle of such a file keeps its fingerprint.
pub(crate) const SAMPLE_EDGE: usize = 4096;

pub(crate) fn hash_bytes(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn hash_sample(head: &[u8], tail: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    head.hash(&mut hasher);
    tail.hash(&mut hasher);
    hasher.finish()
}

/// Content hash from full bytes (cache fill, bytes already read).
pub(crate) fn sample_from_bytes(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    if len <= FULL_HASH_MAX_SIZE {
        return hash_bytes(bytes);
    }
    let head = &bytes[..len.min(SAMPLE_EDGE)];
    let tail = &bytes[len.saturating_sub(len.min(SAMPLE_EDGE))..];
    hash_sample(head, tail)
}

/// Content hash from the file itself (cache hit verification).
pub(crate) fn sample_from_file(path: &Path, len: u64) -> std::io::Result<u64> {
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
    pub(crate) fn new(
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
    pub(crate) fn refresh(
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

    pub(crate) fn source(&mut self, id: FileId) -> FileResult<Source> {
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
    pub(crate) fn is_current(&self, path: &Path) -> bool {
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
    pub(crate) fn resolve_path(&self, id: FileId) -> FileResult<PathBuf> {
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
    pub(crate) fn with_entry<T>(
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
    pub(crate) fn file_bytes(&self, id: FileId) -> FileResult<Bytes> {
        self.with_entry(id, |entry| Ok(entry.bytes.clone()))
    }

    /// Parsed source of a project or package file, cached in the entry.
    pub(crate) fn file_source(&self, id: FileId) -> FileResult<Source> {
        self.with_entry(id, |entry| entry.source(id))
    }
}

/// Folders under this depth below the project root are not listed for the
/// completion of file paths.
pub(crate) const PROJECT_FILES_MAX_DEPTH: usize = 8;

/// At most this many folder entries are looked at when searching a project
/// (for fonts, or for the files completion proposes), so a project opened on
/// a huge folder (or the home directory, when no project is open) cannot
/// stall a compilation.
pub(crate) const PROJECT_SCAN_MAX_ENTRIES: usize = 10_000;

/// Calls `visit` on each file of the project folder `root`, in name order,
/// down to `max_depth` folders below it. Hidden folders, `target` and
/// `node_modules` are skipped, and so are symlinks, which could lead out of
/// the project. At most [`PROJECT_SCAN_MAX_ENTRIES`] entries are looked at.
pub(crate) fn walk_project(root: &Path, max_depth: usize, mut visit: impl FnMut(&Path)) {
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

/// The files of a project folder that completion proposes (see
/// [`walk_project`]), hidden files left out.
pub(crate) fn project_files(root: &Path) -> Vec<FileId> {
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
