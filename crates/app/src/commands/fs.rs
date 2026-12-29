// File system / project management commands

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};

use crate::i18n;
use crate::portal;
use crate::state::{HistoryDbState, ProjectRootState};
use serde::Serialize;
use tauri::Manager;
use typst_ide_core::database::history_db;

/// Paths the user picked through a native dialog (plus the history entries
/// re-granted at startup). Project creation/opening and template asset copies
/// are only allowed inside these paths. This keeps a compromised frontend
/// from reading or creating folders the user never chose, on top of the
/// Flatpak sandbox itself.
static GRANTED_PATHS: OnceLock<Mutex<HashSet<std::path::PathBuf>>> = OnceLock::new();

fn granted_paths() -> Option<std::sync::MutexGuard<'static, HashSet<std::path::PathBuf>>> {
    GRANTED_PATHS
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .ok()
}

/// Records a user-picked path as an allowed source for project operations.
pub(crate) fn register_granted_path(path: &std::path::Path) {
    if let Ok(canonical) = std::fs::canonicalize(path)
        && let Some(mut paths) = granted_paths()
    {
        paths.insert(canonical);
    }
}

/// Whether `path` contains a `..` component. Such a path is never trusted:
/// the lexical prefix checks used by the sandbox do not model what the OS
/// resolves, so `..` must be rejected before any other validation.
fn has_parent_dir(path: &std::path::Path) -> bool {
    path.components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
}

/// Canonical form of `path`, which may not exist yet.
///
/// `std::fs::canonicalize` fails on a missing path, but the sandbox checks
/// must also validate a folder the caller is about to create (or a not yet
/// created leaf). The deepest existing ancestor is therefore canonicalized
/// (symlinks resolved) and the missing tail is re-appended. Returns `None`
/// when no ancestor can be resolved: an unverifiable path is never trusted.
fn canonical_or_existing_ancestor(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Some(canonical);
    }
    let mut ancestor = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !ancestor.exists() {
        let name = ancestor.file_name()?.to_os_string();
        tail.push(name);
        if !ancestor.pop() {
            return None;
        }
    }
    let mut canonical = std::fs::canonicalize(&ancestor).ok()?;
    for name in tail.into_iter().rev() {
        canonical.push(name);
    }
    Some(canonical)
}

/// Whether `path` was user-picked (or lives inside a user-picked folder).
pub(crate) fn is_granted(path: &std::path::Path) -> bool {
    // `..` must never be accepted, even when the lexical result happens to
    // stay inside a granted folder: callers use this as a trust check and the
    // raw fallback below would otherwise compare an unresolved path.
    if has_parent_dir(path) {
        return false;
    }
    let Some(paths) = granted_paths() else {
        return false;
    };
    // A path that does not exist yet must not be compared as raw text: a
    // symlink component inside the granted folder (e.g. `picked/lien ->
    // /elsewhere`, then `picked/lien/new`) would make a path the OS resolves
    // outside look granted, and `create_project`/`activate_project` would then
    // create and anchor a folder outside the picker grant.
    let Some(canonical) = canonical_or_existing_ancestor(path) else {
        return false;
    };
    paths
        .iter()
        .any(|granted| canonical == *granted || canonical.starts_with(granted))
}

/// Whether `dir` is a document-portal mount reachable from inside the
/// sandbox. The path is canonicalized first: a textual prefix check would
/// accept `/run/user/../etc` (and any folder whose name merely starts with
/// `/run/user/`) without the portal ever granting it.
fn is_sandbox_mount(dir: &std::path::Path) -> bool {
    std::fs::canonicalize(dir)
        .map(|canonical| canonical.starts_with("/run/user/"))
        .unwrap_or(false)
}

/// Confirms that a project directory chosen by the frontend is one the user
/// actually picked (or a stored history entry re-granted at startup). Under
/// the Flatpak sandbox only document-portal mounts (canonical paths under
/// `/run/user/`) are reachable anyway, so they are accepted too. Everything
/// else must go through the folder picker: there is deliberately no `$HOME`
/// fallback, a compromised frontend must not be able to open any folder the
/// user never chose.
pub(crate) fn ensure_project_dir_allowed<R: tauri::Runtime>(
    _app: &tauri::AppHandle<R>,
    dir: &std::path::Path,
) -> Result<(), String> {
    if is_granted(dir) {
        return Ok(());
    }
    if portal::is_sandboxed() && is_sandbox_mount(dir) {
        return Ok(());
    }
    Err(i18n::tf(
        "backend.fs.dir_not_allowed",
        &[("path", &dir.display().to_string())],
    ))
}

/// Returns `Ok(canonical)` if `path` resolves (and stays) inside one of the
/// `roots`. Used to restrict destructive file-system commands to the
/// project directory and template roots, even if the frontend
/// (`withGlobalTauri: true`) is compromised, an XSS payload cannot escape
/// the project's working area.
///
/// Symlinks pointing outside the roots are rejected because `canonicalize`
/// resolves them. Canonicalize failures (path does not exist yet) are
/// tolerated only if the deepest *existing* ancestor resolves inside the
/// roots, this defeats `projet/lien -> /etc` followed by a write to
/// `lien/x.txt` (the leaf doesn't exist, so a naive lexical prefix check
/// would happily let the write through and create `/etc/x.txt`).
pub fn assert_within(
    path: &std::path::Path,
    roots: &[&std::path::Path],
) -> Result<std::path::PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err(i18n::t("backend.fs.empty_path"));
    }

    // `..` escapes are rejected up front: for a not-yet-existing target the
    // deepest existing ancestor may still be inside a root while the raw tail
    // re-appended below contains `..`, which the OS would then resolve
    // outside the roots when the caller creates/writes the path.
    if has_parent_dir(path) {
        let display = path.to_string_lossy().into_owned();
        return Err(i18n::tf(
            "backend.fs.parent_dir_component",
            &[("path", &display)],
        ));
    }

    // Preferred path: the target already exists. Canonicalize resolves
    // every symlink in it, so a hit means it really is inside a root.
    if let Ok(canonical) = std::fs::canonicalize(path) {
        for root in roots {
            if let Ok(canon_root) = std::fs::canonicalize(root)
                && canonical.starts_with(&canon_root)
            {
                return Ok(canonical);
            }
        }
        let display = canonical.to_string_lossy().into_owned();
        return Err(i18n::tf("backend.fs.outside_roots", &[("path", &display)]));
    }

    // The target does not exist yet (about to be created). Resolve the
    // deepest ancestor that exists and require IT to be inside a root,
    // comparing the raw lexical path could be tricked by a symlink
    // component (e.g. `projet/lien -> /outside`).
    // The returned path is the canonical ancestor plus the remaining
    // components, so callers can safely use it as the real write target
    // (the leaf would otherwise be silently dropped).
    if let Some(resolved) = canonical_or_existing_ancestor(path) {
        for root in roots {
            if let Ok(canon_root) = std::fs::canonicalize(root)
                && resolved.starts_with(&canon_root)
            {
                return Ok(resolved);
            }
        }
    }
    let display = path.to_string_lossy().into_owned();
    Err(i18n::tf("backend.fs.outside_roots", &[("path", &display)]))
}

/// Returns the project root anchored Rust-side by `set_project_root`, if any. The frontend never contributes a root:
/// a compromised webview cannot widen the sandbox by passing its own `project_root`,
/// the invoke arguments are simply not consulted.
pub(crate) fn anchored_project_root<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Option<std::path::PathBuf> {
    let state = app.try_state::<ProjectRootState>()?;
    let current = state.0.lock().ok()?;
    current.as_ref().cloned()
}

/// Returns the list of FS roots a destructive/read command is allowed to touch:
/// the app's data/config directories (templates, saved history, etc. live there)
/// plus the project root anchored Rust-side by `activate_project`.
pub fn allowed_roots<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Vec<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(data_dir) = app.path().app_data_dir() {
        roots.push(data_dir);
    }
    if let Ok(config_dir) = app.path().app_config_dir() {
        roots.push(config_dir);
    }
    if let Some(p) = anchored_project_root(app) {
        roots.push(p);
    }
    roots
}

/// Anchors the Rust-side project root. Called by `activate_project` only,
/// after `ensure_project_dir_allowed` validated the dir came from a native picker
/// (or from the history re-granted at startup).
/// Also clears the PDF export anchor so switching projects always re-asks for a save destination.
pub(crate) fn set_project_root<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    dir: &std::path::Path,
) {
    let Some(state) = app.try_state::<ProjectRootState>() else {
        return;
    };
    if let Ok(mut current) = state.0.lock() {
        *current = Some(std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()));
    }
    if let Some(export_state) = app.try_state::<crate::state::PdfExportPathState>()
        && let Ok(mut anchor) = export_state.0.lock()
    {
        *anchor = None;
    }
}

/// Verifies that `path` is within the Rust-anchored roots (app data/config dirs + current project root).
/// Returns the canonical path (symlinks resolved) that callers MUST use for the actual I/O,
/// so a symlink swapped between the check and the write cannot escape the roots.
/// Shared by every FS-touching command.
pub(crate) fn check_in_roots<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    path: &str,
) -> Result<std::path::PathBuf, String> {
    let roots = allowed_roots(app);
    let root_refs: Vec<&std::path::Path> = roots.iter().map(|r| r.as_path()).collect();
    assert_within(std::path::Path::new(path), &root_refs)
}

/// Converts a canonicalized path for the core APIs (which take `&str`).
/// Paths come from JSON strings and canonicalize preserves them, so this
/// only rejects pathological non-UTF8 filesystem paths.
pub(crate) fn canonical_str(p: std::path::PathBuf) -> Result<String, String> {
    p.into_os_string()
        .into_string()
        .map_err(|_| i18n::t("backend.fs.path_not_utf8"))
}

fn path_components(name: &str) -> impl Iterator<Item = &str> {
    name.split(['/', '\\']).filter(|s| !s.is_empty())
}

/// Rejects names that would escape the parent directory when joined to it (`..`, absolute paths, embedded separators).
/// Mirrors the frontend `INVALID_NAME` regex but rejects `..` which the regex lets through.
pub fn validate_name_segment(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(i18n::tf("backend.fs.invalid_name", &[("name", name)]));
    }
    if path_components(name).count() != 1 {
        return Err(i18n::tf("backend.fs.name_separators", &[("name", name)]));
    }
    for c in name.chars() {
        if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\0') {
            return Err(i18n::tf(
                "backend.fs.name_forbidden_char",
                &[("name", name)],
            ));
        }
    }
    Ok(())
}

/// Opens a native folder picker dialog and returns the selected path, or `null` if cancelled
#[tauri::command]
pub async fn open_folder_dialog() -> Option<String> {
    let picked = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.dialog.select_folder"))
            .pick_folder()
            .map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .unwrap_or(None);

    if let Some(path) = &picked {
        register_granted_path(std::path::Path::new(path));
    }
    picked
}

/// Creates a new project directory with an optional content in `main.typ` file inside
/// Add an entry to the history database for this project
/// Returns the full path of the created project folder.
///
/// The FS sandbox root is deliberately NOT switched here: the frontend first
/// flushes the previous project's pending autosave (which must still be
/// allowed under the old root) and then calls `activate_project`.
#[tauri::command]
pub async fn create_project(
    app: tauri::AppHandle,
    state: tauri::State<'_, HistoryDbState>,
    name: String,
    base_path: String,
    content: Option<String>,
) -> Result<String, String> {
    // Reject `.`, `..`, separators, and absolute paths. The frontend
    // `INVALID_NAME` regex blocks separators but lets `..` through;
    // validate here on the backend so a compromised frontend cannot create
    // files outside `base_path`.
    validate_name_segment(&name)?;

    let base = std::path::PathBuf::from(&base_path);
    ensure_project_dir_allowed(&app, &base)?;
    let project_path = base.join(&name);
    write_new_project(&project_path, content.as_deref().unwrap_or(""))?;
    // Add an entry to the history database
    {
        let conn = state.0.lock().map_err(|e| e.to_string())?;
        // The project was created inside a picked base folder: its path is
        // picker-validated, so it may be re-granted at the next startup.
        history_db::add_entry(&conn, &name, &project_path.to_string_lossy(), true)
            .map_err(|e| e.to_string())?;
    }

    Ok(project_path.to_string_lossy().into_owned())
}

/// Creates the folder `dir` with `content` as its `main.typ`.
///
/// A folder that already has a `main.typ` is refused: the editor would show
/// `content` for that file, and the first autosave would overwrite it.
fn write_new_project(dir: &Path, content: &str) -> Result<(), String> {
    let typ_path = dir.join("main.typ");
    if std::fs::symlink_metadata(&typ_path).is_ok() {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        return Err(i18n::tf("backend.project.exists", &[("name", &name)]));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    typst_ide_core::fs::write_atomic(&typ_path, content.as_bytes()).map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct ProjectInfo {
    name: String,
    path: String,
    typ_file: String,
    content: String,
}

/// Opens an existing project directory and returns its main file and content.
/// The main file is `typ_file` when given (a `.typ` file opened from the file
/// manager), else a `.typ` file of the folder, `main.typ` when present.
///
/// Does all validation/IO but does NOT change the anchored project root: the
/// frontend must be able to flush the previous project's pending autosave
/// (checked against the old root) before switching. It then calls
/// `activate_project`. A failed open therefore leaves the sandbox untouched.
#[tauri::command]
pub async fn open_project<R: tauri::Runtime + 'static>(
    app: tauri::AppHandle<R>,
    dir_path: String,
    typ_file: Option<String>,
) -> Result<ProjectInfo, String> {
    let dir = std::path::PathBuf::from(&dir_path);
    ensure_project_dir_allowed(&app, &dir)?;
    let typ_path = match typ_file {
        Some(name) => chosen_typ_file(&dir, &name)?,
        None => main_typ_file(&dir)?,
    };

    let content = std::fs::read_to_string(&typ_path).map_err(|e| e.to_string())?;
    let name = dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let typ_file = typ_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    Ok(ProjectInfo {
        name,
        path: dir_path,
        typ_file,
        content,
    })
}

/// `name` as the main file of `dir`: a `.typ` file directly in the folder,
/// never a path that could lead elsewhere.
fn chosen_typ_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
    validate_name_segment(name)?;
    let path = dir.join(name);
    let is_typ = Path::new(name).extension().is_some_and(|ext| ext == "typ");
    if !is_typ || !path.is_file() {
        return Err(i18n::tf(
            "backend.project.typ_file_missing",
            &[("name", name)],
        ));
    }
    Ok(path)
}

/// The main file of a folder opened without one: `main.typ`, the Typst
/// convention, else the first `.typ` file in alphabetical order.
fn main_typ_file(dir: &Path) -> Result<PathBuf, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut typ_paths: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "typ"))
        .collect();
    // `read_dir` order is unspecified; opening the same project twice must
    // yield the same file. `main.typ` is the Typst convention, fall back to
    // the first `.typ` in alphabetical order.
    let typ_path = if let Some(i) = typ_paths
        .iter()
        .position(|p| p.file_name().is_some_and(|n| n == "main.typ"))
    {
        Some(typ_paths.remove(i))
    } else {
        typ_paths.sort();
        typ_paths.into_iter().next()
    };
    typ_path.ok_or_else(|| i18n::t("backend.project.no_typ_file"))
}

/// Anchors the project root after the frontend flushed the previous project's
/// pending autosave. `open_project` / `create_project` only validate and do
/// their IO; the root is switched here, as the last step of a project switch.
/// The grant check is re-run so a forged invoke cannot anchor an arbitrary
/// folder without a picker grant (or a history re-grant).
#[tauri::command]
pub async fn activate_project<R: tauri::Runtime + 'static>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, HistoryDbState>,
    dir_path: String,
) -> Result<(), String> {
    let dir = std::path::PathBuf::from(&dir_path);
    ensure_project_dir_allowed(&app, &dir)?;
    set_project_root(&app, &dir);
    // Opening (not merely previewing) a picked project records it in history
    // as picker-granted, so "recent projects" survive a restart without
    // re-opening the whole FS sandbox to arbitrary stored paths.
    if let Ok(conn) = state.0.lock() {
        remember_granted_project(&conn, &dir, &dir_path);
    }
    Ok(())
}

/// Records `dir` in the history as picker-granted, but only when it actually
/// is granted. History paths that were merely typed are never upgraded here.
fn remember_granted_project(conn: &rusqlite::Connection, dir: &std::path::Path, dir_path: &str) {
    if !is_granted(dir) {
        return;
    }
    let name = dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    // Best effort: a history write failure must not abort a project switch.
    let _ = history_db::add_entry(conn, &name, dir_path, true);
}

#[tauri::command(async)]
pub fn read_file(app: tauri::AppHandle, path: String) -> Result<String, String> {
    let path = check_in_roots(&app, &path)?;
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

/// Writes `content` to the file at `path`, creating intermediate directories if needed
#[tauri::command]
pub async fn save_file(
    app: tauri::AppHandle,
    path: String,
    content: String,
) -> Result<String, String> {
    let path = check_in_roots(&app, &path)?;
    // Atomic write + fsync off the async runtime workers; returns the FNV-1a
    // hash of the written content so the frontend's external-change detection
    // never has to hash the editor buffer itself.
    tauri::async_runtime::spawn_blocking(move || {
        typst_ide_core::fs::write_atomic(path, content.as_bytes()).map_err(|e| e.to_string())?;
        Ok(fnv1a_hex(content.as_bytes()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Renames `old` to `new`, refusing to replace an existing destination.
///
/// `std::fs::rename` silently replaces the target on Unix, which lost user
/// data when the file manager moved a file onto a name that was already taken
/// but invisible in the tree (hidden files are not listed), or onto a folder.
/// The check lives next to the actual rename so every caller is covered: the
/// file manager move, the rename dialog and the bibliography `.bib` rename.
///
/// Any existing directory entry counts as taken, including a dangling
/// symlink: replacing it would silently destroy the link. A case-only rename
/// on a case-insensitive filesystem must still work, so both paths are
/// canonicalized: when they resolve to the same file this is not an overwrite.
fn rename_no_overwrite(old: &Path, new: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(new).is_ok() {
        let same_file = match (std::fs::canonicalize(old), std::fs::canonicalize(new)) {
            (Ok(old_canonical), Ok(new_canonical)) => old_canonical == new_canonical,
            _ => false,
        };
        if !same_file {
            // The user-facing message is localized at the `rename_file`
            // command boundary (from the `AlreadyExists` kind), so the helper
            // itself stays a plain English technical error.
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("destination already exists: {}", new.display()),
            ));
        }
    }
    std::fs::rename(old, new)
}

/// Maps a `rename_no_overwrite` failure to the user-facing message: a
/// destination collision is localized (the helper itself keeps a plain
/// technical English message), every other IO error is passed through.
fn rename_error_message(error: &std::io::Error, new_path: &Path) -> String {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        i18n::tf(
            "backend.fs.rename_exists",
            &[("path", &new_path.to_string_lossy())],
        )
    } else {
        error.to_string()
    }
}

#[tauri::command(async)]
pub fn rename_file(
    app: tauri::AppHandle,
    old_path: String,
    new_path: String,
) -> Result<(), String> {
    let old_path = check_in_roots(&app, &old_path)?;
    let new_path = check_in_roots(&app, &new_path)?;
    rename_no_overwrite(&old_path, &new_path).map_err(|e| rename_error_message(&e, &new_path))
}

#[derive(Serialize)]
pub struct FileEntry {
    name: String,
    /// Relative path from the project root (e.g. "images/photo.png")
    relative_path: String,
    is_dir: bool,
    size: u64,
    extension: String,
}

/// Lists all files and directories recursively inside `dir_path`.
/// Returns a flat list; the frontend builds the tree from relative paths.
#[tauri::command(async)]
pub fn list_directory(app: tauri::AppHandle, dir_path: String) -> Result<Vec<FileEntry>, String> {
    let root = check_in_roots(&app, &dir_path)?;
    if !root.is_dir() {
        return Err(i18n::t("backend.fs.not_a_directory"));
    }
    let mut entries = Vec::new();
    collect_entries(&root, &root, &mut entries)?;
    // Sort: directories first, then alphabetical
    entries.sort_by(|a, b| {
        if a.is_dir != b.is_dir {
            b.is_dir.cmp(&a.is_dir)
        } else {
            a.name.cmp(&b.name)
        }
    });
    Ok(entries)
}

fn collect_entries(
    root: &std::path::Path,
    dir: &std::path::Path,
    out: &mut Vec<FileEntry>,
) -> Result<(), String> {
    let read_dir = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    for entry in read_dir {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        // Skip hidden files/dirs that start with '.'
        if name.starts_with('.') {
            continue;
        }
        let sym_meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        let is_link = sym_meta.file_type().is_symlink();
        // Resolve for display only; a broken symlink degrades gracefully to
        // an empty entry instead of aborting the whole listing.
        let resolved = if is_link {
            std::fs::metadata(&path).ok()
        } else {
            Some(sym_meta)
        };
        let is_dir = resolved.as_ref().is_some_and(|m| m.is_dir());
        let size = resolved.as_ref().map_or(0, |m| m.len());
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned()
            // Normalize to forward slashes so the JS frontend (which uses
            // `split('/')`, `lastIndexOf('/')` and `startsWith(folder + '/')`
            // on `relative_path`) works on Windows too, `Path::strip_prefix`
            // yields OS-native separators (backslashes on Windows), which
            // collapses the file-manager tree into a flat list.
            .replace('\\', "/");
        let ext = if !is_dir {
            path.extension()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else {
            String::new()
        };
        out.push(FileEntry {
            name,
            relative_path: relative,
            is_dir,
            size,
            extension: ext,
        });
        // Never recurse through symlinked directories : a `ln -s . self`
        // inside the project would otherwise loop forever, and a symlink can
        // point anywhere on disk (escaping the project roots).
        if is_dir && !is_link {
            collect_entries(root, &path, out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    #[test]
    fn fnv1a_hex_matches_the_frontend_hash() {
        // Same vectors as frontend/tests/file-hash.test.js.
        assert_eq!(super::fnv1a_hex(b""), "811c9dc5");
        assert_eq!(super::fnv1a_hex(b"a"), "e40c292c");
        assert_eq!(super::fnv1a_hex(b"hello world"), "d58b3fa7");
        assert_eq!(super::fnv1a_hex(b"foobar"), "bf9cf968");
    }
    use super::FileEntry;
    use tauri::Manager;

    #[test]
    fn a_new_project_never_takes_over_an_existing_main_file() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("thesis");
        super::write_new_project(&project, "draft").unwrap();
        let main = project.join("main.typ");
        assert_eq!(std::fs::read_to_string(&main).unwrap(), "draft");

        assert!(super::write_new_project(&project, "").is_err());
        assert_eq!(std::fs::read_to_string(&main).unwrap(), "draft");
    }

    /// Mock app carrying the FS anchors used by the sandbox tests below.
    fn mock_app() -> tauri::App<tauri::test::MockRuntime> {
        tauri::test::mock_builder()
            .manage(crate::state::ProjectRootState(std::sync::Mutex::new(None)))
            .manage(crate::state::PdfExportPathState(std::sync::Mutex::new(
                None,
            )))
            .manage(crate::state::HistoryDbState(std::sync::Mutex::new(
                typst_ide_core::database::history_db::init_db(":memory:").unwrap(),
            )))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap()
    }

    fn collect(root: &std::path::Path) -> Vec<FileEntry> {
        let mut out = Vec::new();
        super::collect_entries(root, root, &mut out).unwrap();
        out
    }

    #[test]
    fn collect_entries_flattens_a_small_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(root.join("sub/nested")).unwrap();
        std::fs::write(root.join("main.typ"), "hello").unwrap();
        std::fs::write(root.join("sub/nested/pic.png"), "x").unwrap();

        let mut rels: Vec<String> = collect(&root)
            .into_iter()
            .map(|e| e.relative_path)
            .collect();
        rels.sort();
        assert_eq!(
            rels,
            vec!["main.typ", "sub", "sub/nested", "sub/nested/pic.png"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn collect_entries_does_not_recurse_through_directory_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/file.txt"), "x").unwrap();
        // `ln -s . a/self` : recursing would loop forever.
        symlink(".", root.join("a/self")).unwrap();

        // The listing must terminate and contain the real file exactly once.
        let mut rels: Vec<String> = collect(&root)
            .into_iter()
            .map(|e| e.relative_path)
            .collect();
        rels.sort();
        assert_eq!(rels, vec!["a", "a/file.txt", "a/self"]);
    }

    #[cfg(unix)]
    #[test]
    fn collect_entries_tolerates_broken_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        symlink("/nonexistent/target", root.join("dangling")).unwrap();

        let rels: Vec<String> = collect(&root)
            .into_iter()
            .map(|e| e.relative_path)
            .collect();
        assert_eq!(rels, vec!["dangling"]);
    }

    // -----------------------------------------------------------
    // `..` escapes (assert_within / is_granted)
    // -----------------------------------------------------------

    #[test]
    fn assert_within_rejects_parent_dir_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let roots = [root.as_path()];

        // `nope` does not exist, so the deepest existing ancestor found by
        // the old code was the root itself; the raw `..` tail was re-appended
        // and the OS would then resolve the write outside the root.
        let outside = root.join("nope/../../../outside.txt");
        assert!(
            super::assert_within(&outside, &roots).is_err(),
            "`..` escape must be rejected even when the existing ancestor is the root"
        );
        let passwd = root.join("nope/../../../etc/passwd");
        assert!(
            super::assert_within(&passwd, &roots).is_err(),
            "`..` escape towards /etc/passwd must be rejected"
        );
        // One level up is enough to leave the root.
        let sibling = root.join("nope/../../outside.txt");
        assert!(super::assert_within(&sibling, &roots).is_err());
    }

    #[test]
    fn assert_within_still_accepts_a_missing_leaf_under_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let roots = [root.as_path()];

        let target = root.join("new-dir/leaf.txt");
        let resolved = super::assert_within(&target, &roots)
            .expect("a not-yet-created leaf under the root must still be allowed");
        assert_eq!(
            resolved,
            std::fs::canonicalize(&root)
                .unwrap()
                .join("new-dir/leaf.txt")
        );
    }

    #[test]
    fn is_granted_rejects_parent_dir_components() {
        let dir = tempfile::tempdir().unwrap();
        let picked = dir.path().join("picked");
        std::fs::create_dir_all(picked.join("sub")).unwrap();
        super::register_granted_path(&picked);

        assert!(super::is_granted(&picked));
        assert!(super::is_granted(&picked.join("sub/file.txt")));
        assert!(!super::is_granted(&picked.join("../../x")));
        assert!(!super::is_granted(&picked.join("sub/../x")));
    }

    #[cfg(unix)]
    #[test]
    fn is_granted_resolves_a_missing_tail_instead_of_comparing_raw_text() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let picked = dir.path().join("picked");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(picked.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        symlink(&outside, picked.join("escape")).unwrap();
        // A symlink that stays inside the grant must keep working.
        symlink(picked.join("sub"), picked.join("alias")).unwrap();
        super::register_granted_path(&picked);

        // `picked/escape/new` does not exist, so the old raw-text fallback
        // compared the lexical path and accepted it, while the OS resolves it
        // to `outside/new`: create_project would have created a folder outside
        // the grant and activate_project anchored it.
        assert!(!super::is_granted(&picked.join("escape")));
        assert!(!super::is_granted(&picked.join("escape/new")));
        assert!(!super::is_granted(&picked.join("escape/new/project")));

        // The same path through a symlink pointing inside the grant is fine.
        assert!(super::is_granted(&picked.join("alias/new")));
        // And so is a plain not-yet-created folder under the grant.
        assert!(super::is_granted(&picked.join("new/project")));
    }

    #[cfg(unix)]
    #[test]
    fn unpicked_folder_below_a_granted_symlink_is_rejected() {
        use std::os::unix::fs::symlink;

        // The same escape, checked at the command gate: `ensure_project_dir_allowed`
        // must not accept a folder that only looks granted lexically.
        let app = mock_app();
        let dir = tempfile::tempdir().unwrap();
        let picked = dir.path().join("picked");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&picked).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        symlink(&outside, picked.join("escape")).unwrap();
        super::register_granted_path(&picked);

        assert!(
            super::ensure_project_dir_allowed(app.handle(), &picked.join("escape/new")).is_err(),
            "a folder resolved outside the picker grant must be rejected"
        );
        assert!(
            super::ensure_project_dir_allowed(app.handle(), &picked.join("new")).is_ok(),
            "a not-yet-created folder inside the grant must still be accepted"
        );
    }

    // -----------------------------------------------------------
    // Project directory grants (Flatpak portal model)
    // -----------------------------------------------------------

    #[test]
    fn sandbox_mount_requires_a_canonical_run_user_path() {
        // Textual prefix is not enough: nothing is actually mounted there.
        assert!(!super::is_sandbox_mount(std::path::Path::new(
            "/run/user/999999999/typst-ide-not-mounted"
        )));
        let dir = tempfile::tempdir().unwrap();
        assert!(!super::is_sandbox_mount(dir.path()));
    }

    #[test]
    fn unpicked_home_folder_is_rejected() {
        let app = mock_app();
        let home = app.path().home_dir().unwrap();
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let target = home.join(format!("typst-ide-nonexistent-{unique}"));
        assert!(!target.exists());
        assert!(
            super::ensure_project_dir_allowed(app.handle(), &target).is_err(),
            "a folder under $HOME that was never picked must be rejected"
        );
    }

    #[test]
    fn granted_folder_is_still_accepted() {
        let app = mock_app();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();

        assert!(super::ensure_project_dir_allowed(app.handle(), &project).is_err());
        super::register_granted_path(&project);
        assert!(super::ensure_project_dir_allowed(app.handle(), &project).is_ok());
    }

    #[test]
    fn only_picker_granted_paths_are_recorded_as_granted_in_history() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let project_str = project.to_string_lossy().into_owned();

        let conn = typst_ide_core::database::history_db::init_db(":memory:").unwrap();

        // A path that was never picked is not recorded as granted.
        super::remember_granted_project(&conn, &project, &project_str);
        assert!(
            typst_ide_core::database::history_db::get_granted_paths(&conn)
                .unwrap()
                .is_empty()
        );

        // Once picked, it is recorded and can be re-granted at startup.
        super::register_granted_path(&project);
        super::remember_granted_project(&conn, &project, &project_str);
        assert_eq!(
            typst_ide_core::database::history_db::get_granted_paths(&conn).unwrap(),
            vec![project_str]
        );
    }

    #[test]
    fn open_project_does_not_anchor_the_new_root_before_activation() {
        let app = mock_app();
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("current");
        std::fs::create_dir_all(&current).unwrap();
        let other = dir.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("main.typ"), "other content").unwrap();

        super::register_granted_path(&other);
        super::set_project_root(app.handle(), &current);
        let anchored = super::anchored_project_root(app.handle());

        // A successful open must still leave the previous project anchored: the
        // frontend flushes the old autosave before calling `activate_project`.
        let info = tauri::async_runtime::block_on(super::open_project(
            app.handle().clone(),
            other.to_string_lossy().into_owned(),
            None,
        ))
        .expect("a folder with a .typ file must open");
        assert_eq!(info.content, "other content");
        assert_eq!(
            super::anchored_project_root(app.handle()),
            anchored,
            "open_project must not switch the sandbox root: activate_project does"
        );

        // Only the activation anchors the new root.
        tauri::async_runtime::block_on(super::activate_project(
            app.handle().clone(),
            app.state::<crate::state::HistoryDbState>(),
            info.path.clone(),
        ))
        .expect("the opened folder is picker-granted");
        assert_eq!(
            super::anchored_project_root(app.handle()),
            Some(std::fs::canonicalize(&other).unwrap())
        );
    }

    #[test]
    fn failed_open_project_does_not_switch_the_anchored_root() {
        let app = mock_app();
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("current");
        std::fs::create_dir_all(&current).unwrap();
        let broken = dir.path().join("broken");
        std::fs::create_dir_all(&broken).unwrap(); // no `.typ` file inside

        super::register_granted_path(&broken);
        super::set_project_root(app.handle(), &current);
        let anchored = super::anchored_project_root(app.handle());
        assert_eq!(
            anchored,
            Some(std::fs::canonicalize(&current).unwrap()),
            "precondition: the previous project is anchored"
        );

        let result = tauri::async_runtime::block_on(super::open_project(
            app.handle().clone(),
            broken.to_string_lossy().into_owned(),
            None,
        ));
        assert!(result.is_err(), "a folder without `.typ` must fail to open");
        assert_eq!(
            super::anchored_project_root(app.handle()),
            anchored,
            "a failed open must leave the previous project root anchored"
        );
    }

    #[test]
    fn open_project_uses_the_given_typ_file_as_main_file() {
        let app = mock_app();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("main.typ"), "main").unwrap();
        std::fs::write(project.join("chapter.typ"), "chapter").unwrap();
        std::fs::write(project.join("notes.txt"), "notes").unwrap();
        std::fs::write(dir.path().join("outside.typ"), "outside").unwrap();
        super::register_granted_path(&project);

        let open = |typ_file: Option<&str>| {
            tauri::async_runtime::block_on(super::open_project(
                app.handle().clone(),
                project.to_string_lossy().into_owned(),
                typ_file.map(str::to_owned),
            ))
        };

        let info = open(Some("chapter.typ")).expect("a .typ file of the folder opens");
        assert_eq!(
            (info.typ_file.as_str(), info.content.as_str()),
            ("chapter.typ", "chapter")
        );
        assert_eq!(open(None).unwrap().typ_file, "main.typ");

        // Only a `.typ` file directly in the folder: never another file or a path.
        for refused in [
            "notes.txt",
            "missing.typ",
            "../outside.typ",
            "sub/chapter.typ",
            "",
        ] {
            assert!(open(Some(refused)).is_err(), "{refused:?} must be refused");
        }
    }

    #[cfg(unix)]
    #[test]
    fn delete_removes_symlink_without_following_it() {
        use std::os::unix::fs::symlink;

        let app = mock_app();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let outside = dir.path().join("outside.txt");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(&outside, "keep").unwrap();
        let link = root.join("link.txt");
        symlink(&outside, &link).unwrap();
        super::set_project_root(app.handle(), &root);

        super::delete_file_or_dir_from_roots(&link, &[root.as_path()]).unwrap();

        assert!(std::fs::symlink_metadata(&link).is_err());
        assert_eq!(std::fs::read_to_string(outside).unwrap(), "keep");
    }

    #[test]
    fn delete_refuses_the_allowed_root_itself() {
        let app = mock_app();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        super::set_project_root(app.handle(), &root);

        assert!(super::delete_file_or_dir_from_roots(&root, &[root.as_path()]).is_err());
        assert!(root.is_dir());
    }

    // -----------------------------------------------------------
    // rename_no_overwrite (a move must never replace an existing file)
    // -----------------------------------------------------------

    #[test]
    fn rename_no_overwrite_refuses_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("source.typ");
        let new = dir.path().join("target.typ");
        std::fs::write(&old, "source").unwrap();
        std::fs::write(&new, "target").unwrap();

        let err = super::rename_no_overwrite(&old, &new)
            .expect_err("an existing destination must never be replaced");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        // The helper's own message stays a plain technical English string: the
        // localized text is produced at the `rename_file` command boundary, so
        // this test must not depend on the host/UI language.
        assert!(
            !err.to_string().is_empty(),
            "the error must explain the collision"
        );
        // Both files are untouched: no data loss.
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "target");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "source");
        assert!(old.exists(), "the source must be left in place");
    }

    #[test]
    fn rename_file_maps_the_collision_to_a_localized_message() {
        let new = std::path::Path::new("/tmp/target.typ");
        let collision = std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "destination already exists",
        );
        let message = super::rename_error_message(&collision, new);
        // Language-agnostic: both locales include the target path, and the
        // message must not be the helper's internal English error anymore.
        assert!(
            message.contains("target.typ"),
            "the localized message must name the destination, got: {message}"
        );
        assert!(
            !message.starts_with("destination already exists"),
            "the command must localize the helper error, got: {message}"
        );

        // Any other IO error keeps its technical (OS) message.
        let other = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied");
        assert_eq!(
            super::rename_error_message(&other, new),
            "permission denied"
        );
    }

    #[test]
    fn rename_no_overwrite_renames_when_the_destination_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("source.typ");
        let new = dir.path().join("target.typ");
        std::fs::write(&old, "source").unwrap();

        super::rename_no_overwrite(&old, &new).unwrap();
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "source");
    }

    #[test]
    fn rename_no_overwrite_allows_a_same_file_rename() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.typ");
        std::fs::write(&file, "content").unwrap();

        // Renaming a file onto itself is a no-op, not an overwrite.
        super::rename_no_overwrite(&file, &file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "content");

        // A path resolving to the same file (what a case-only rename looks
        // like on a case-insensitive filesystem) is allowed too.
        let same_file = dir.path().join(".").join("main.typ");
        super::rename_no_overwrite(&file, &same_file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "content");
    }

    #[test]
    fn rename_no_overwrite_works_for_directories() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old-dir");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("main.typ"), "content").unwrap();

        let free = dir.path().join("new-dir");
        super::rename_no_overwrite(&old, &free).unwrap();
        assert!(!old.exists());
        assert_eq!(
            std::fs::read_to_string(free.join("main.typ")).unwrap(),
            "content"
        );

        // A directory is an existing destination like any other: refusing
        // here also prevents merging the source into it.
        let taken = dir.path().join("taken-dir");
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("keep.typ"), "keep").unwrap();
        let err = super::rename_no_overwrite(&free, &taken)
            .expect_err("an existing directory must not be replaced");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read_to_string(taken.join("keep.typ")).unwrap(),
            "keep"
        );
        assert_eq!(
            std::fs::read_to_string(free.join("main.typ")).unwrap(),
            "content"
        );
    }

    #[test]
    fn import_file_primitive_never_overwrites_a_reserved_name() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let dest = dir.path().join("dest");
        std::fs::write(&source, "source").unwrap();
        std::fs::write(&dest, "keep").unwrap();

        let error = super::copy_file_no_replace(&source, &dest).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(dest).unwrap(), "keep");
    }

    // -----------------------------------------------------------
    // unique_dest_path (imports must never overwrite project files)
    // -----------------------------------------------------------

    #[test]
    fn unique_dest_path_keeps_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            super::unique_dest_path(dir.path(), "main.typ"),
            dir.path().join("main.typ")
        );
    }

    #[test]
    fn unique_dest_path_adds_increasing_suffixes_and_keeps_the_extension() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("photo.png"), "a").unwrap();
        assert_eq!(
            super::unique_dest_path(dir.path(), "photo.png"),
            dir.path().join("photo (1).png")
        );
        std::fs::write(dir.path().join("photo (1).png"), "b").unwrap();
        assert_eq!(
            super::unique_dest_path(dir.path(), "photo.png"),
            dir.path().join("photo (2).png")
        );
        // The suffix goes before the last extension only.
        std::fs::write(dir.path().join("archive.tar.gz"), "c").unwrap();
        assert_eq!(
            super::unique_dest_path(dir.path(), "archive.tar.gz"),
            dir.path().join("archive.tar (1).gz")
        );
    }

    #[test]
    fn unique_dest_path_handles_extensionless_names_and_dotfiles() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README"), "a").unwrap();
        assert_eq!(
            super::unique_dest_path(dir.path(), "README"),
            dir.path().join("README (1)")
        );

        // `.env` has no extension for `Path`: the dot must stay in front.
        std::fs::write(dir.path().join(".env"), "a").unwrap();
        assert_eq!(
            super::unique_dest_path(dir.path(), ".env"),
            dir.path().join(".env (1)")
        );

        // A hidden file that does have an extension keeps it.
        std::fs::write(dir.path().join(".env.local"), "a").unwrap();
        assert_eq!(
            super::unique_dest_path(dir.path(), ".env.local"),
            dir.path().join(".env (1).local")
        );
    }

    #[test]
    fn unique_dest_path_treats_an_existing_directory_as_a_collision() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("assets")).unwrap();
        assert_eq!(
            super::unique_dest_path(dir.path(), "assets"),
            dir.path().join("assets (1)")
        );
    }

    #[test]
    fn importing_a_folder_never_merges_into_an_existing_one() {
        let dir = tempfile::tempdir().unwrap();
        let dest_dir = dir.path().join("project");
        let src = dir.path().join("imported");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("main.typ"), "imported").unwrap();

        // The project already has a folder with the imported name and its own
        // content: merging would silently overwrite `main.typ`.
        std::fs::create_dir_all(dest_dir.join("imported")).unwrap();
        std::fs::write(dest_dir.join("imported/main.typ"), "project").unwrap();

        let name = super::copy_folder_into(&dest_dir, &src).unwrap();
        assert_eq!(name, "imported (1)");
        assert_eq!(
            std::fs::read_to_string(dest_dir.join("imported/main.typ")).unwrap(),
            "project",
            "the project's folder must be left untouched"
        );
        assert_eq!(
            std::fs::read_to_string(dest_dir.join("imported (1)/main.typ")).unwrap(),
            "imported"
        );

        // Importing the same folder again keeps adding numbered copies.
        assert_eq!(
            super::copy_folder_into(&dest_dir, &src).unwrap(),
            "imported (2)"
        );
    }

    #[test]
    fn replacing_a_file_with_itself_is_rejected_without_truncating_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.typ");
        std::fs::write(&file, "keep this content").unwrap();

        assert!(super::replace_file_from(&file, &file).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "keep this content");
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_file_with_a_hard_link_to_it_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.typ");
        let alias = dir.path().join("alias.typ");
        std::fs::write(&file, "keep this content").unwrap();
        std::fs::hard_link(&file, &alias).unwrap();

        assert!(super::replace_file_from(&alias, &file).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "keep this content");
    }

    // -----------------------------------------------------------
    // copy_dir_recursive (no symlink loops, no copy into itself)
    // -----------------------------------------------------------

    #[test]
    fn copy_dir_recursive_copies_a_nested_tree() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("a/b")).unwrap();
        std::fs::write(src.join("main.typ"), "main").unwrap();
        std::fs::write(src.join("a/b/pic.png"), "pic").unwrap();

        let dest = dir.path().join("dest");
        super::copy_dir_recursive(&src, &dest).unwrap();
        assert_eq!(
            std::fs::read_to_string(dest.join("main.typ")).unwrap(),
            "main"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("a/b/pic.png")).unwrap(),
            "pic"
        );
    }

    #[test]
    fn copy_dir_recursive_rejects_a_destination_inside_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("main.typ"), "main").unwrap();

        // Importing the folder into one of its own subfolders must be refused
        // before anything is written (the copy would otherwise include the
        // destination it is creating).
        let dest = src.join("sub/copy");
        assert!(super::copy_dir_recursive(&src, &dest).is_err());
        assert!(!dest.exists(), "nothing may be written before the check");
        assert_eq!(
            std::fs::read_to_string(src.join("main.typ")).unwrap(),
            "main"
        );

        // The source itself is refused too.
        assert!(super::copy_dir_recursive(&src, &src).is_err());
        // An existing subdirectory of the source is refused as well.
        assert!(super::copy_dir_recursive(&src, &src.join("sub")).is_err());
        assert_eq!(
            std::fs::read_to_string(src.join("main.typ")).unwrap(),
            "main"
        );
    }

    #[cfg(unix)]
    #[test]
    fn copy_dir_recursive_does_not_follow_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub/real.txt"), "real").unwrap();
        // `ln -s . self`: following it would recurse until the disk is full.
        symlink(".", src.join("sub/self")).unwrap();
        // A symlinked file pointing outside the tree must not be copied.
        symlink("/etc/passwd", src.join("leak.txt")).unwrap();

        let dest = dir.path().join("dest");
        // Must terminate.
        super::copy_dir_recursive(&src, &dest).unwrap();

        // The real tree is copied exactly once and without any symlink.
        let copied: Vec<String> = {
            let mut paths = Vec::new();
            let mut stack = vec![dest.clone()];
            while let Some(current) = stack.pop() {
                for entry in std::fs::read_dir(&current).unwrap() {
                    let entry = entry.unwrap();
                    let path = entry.path();
                    if entry.file_type().unwrap().is_dir() {
                        stack.push(path.clone());
                    }
                    paths.push(
                        path.strip_prefix(&dest)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                }
            }
            paths.sort();
            paths
        };
        assert_eq!(copied, vec!["sub", "sub/real.txt"]);
        assert_eq!(
            std::fs::read_to_string(dest.join("sub/real.txt")).unwrap(),
            "real"
        );
        assert!(
            std::fs::symlink_metadata(dest.join("sub/self")).is_err(),
            "the self symlink must be skipped"
        );
        assert!(
            std::fs::symlink_metadata(dest.join("leak.txt")).is_err(),
            "a symlinked file must be skipped"
        );
    }
}

/// Creates a directory (including parents if needed)
#[tauri::command(async)]
pub fn create_dir(app: tauri::AppHandle, dir_path: String) -> Result<(), String> {
    let dir_path = check_in_roots(&app, &dir_path)?;
    std::fs::create_dir_all(dir_path).map_err(|e| e.to_string())
}

/// Deletes a file or directory (recursively)
#[tauri::command(async)]
pub fn delete_file_or_dir(app: tauri::AppHandle, path: String) -> Result<(), String> {
    let roots = allowed_roots(&app);
    let root_refs: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
    delete_file_or_dir_from_roots(Path::new(&path), &root_refs)
}

fn delete_file_or_dir_from_roots(path: &Path, roots: &[&Path]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| i18n::t("backend.fs.empty_path"))?;
    let canonical_parent = assert_within(parent, roots)?;
    let name = path
        .file_name()
        .ok_or_else(|| i18n::t("backend.fs.empty_path"))?;
    let target = canonical_parent.join(name);
    if !roots.iter().any(|root| {
        std::fs::canonicalize(root).is_ok_and(|root| target != root && target.starts_with(root))
    }) {
        return Err(i18n::tf(
            "backend.fs.outside_roots",
            &[("path", &target.to_string_lossy())],
        ));
    }
    let metadata = std::fs::symlink_metadata(&target).map_err(|e| e.to_string())?;
    if metadata.file_type().is_dir() {
        std::fs::remove_dir_all(target).map_err(|e| e.to_string())
    } else {
        std::fs::remove_file(target).map_err(|e| e.to_string())
    }
}

/// Computes the FNV-1a 32-bit hash of a file's content (hex, 8 chars).
/// Matches the JS implementation in `frontend/src/js/file-hash.js`.
/// Used to detect external modifications of the file being edited;
/// 32 bits are plenty for a couple of candidate states.
#[tauri::command(async)]
pub fn file_hash(app: tauri::AppHandle, path: String) -> Result<String, String> {
    let path = check_in_roots(&app, &path)?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    Ok(fnv1a_hex(&bytes))
}

/// FNV-1a 32-bit hash as 8 lowercase hex digits (same as the frontend's
/// `hashText`, see frontend/src/js/file-hash.js).
pub fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u32 = 0x811c9dc5;
    for &b in bytes {
        hash = (hash ^ b as u32).wrapping_mul(0x01000193);
    }
    format!("{hash:08x}")
}

/// Cheap change marker of a file: `"<len>:<mtime ns>"`. The external-change
/// poll compares it first and only hashes the file when it moved.
#[tauri::command(async)]
pub fn file_stat(app: tauri::AppHandle, path: String) -> Result<String, String> {
    let path = check_in_roots(&app, &path)?;
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Ok(format!("{}:{mtime}", meta.len()))
}

/// Reads an image file and returns it as a base64 data URL
#[tauri::command(async)]
pub fn read_image_as_base64(app: tauri::AppHandle, path: String) -> Result<String, String> {
    use base64::Engine;
    let p = check_in_roots(&app, &path)?;
    let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
    // Infer MIME type from extension
    let ext = p
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" | "svgz" => "image/svg+xml",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        _ => "image/png",
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(format!("data:{mime};base64,{b64}"))
}

/// Whether `path` already exists as a directory entry.
///
/// `symlink_metadata` does not follow the link, so a dangling symlink counts
/// as taken: writing to it would follow the link and create/modify a file
/// somewhere else instead of creating a new entry here.
#[cfg(test)]
fn path_is_taken(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn copy_file_no_replace(src: &Path, dest: &Path) -> std::io::Result<()> {
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)?;
    let result = (|| {
        let mut input = std::fs::File::open(src)?;
        std::io::copy(&mut input, &mut output)?;
        output.set_permissions(std::fs::metadata(src)?.permissions())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// Returns a free path in `dir` for `file_name`, adding a numeric suffix when
/// the name is already taken (`photo.png` -> `photo (1).png`).
///
/// The extension is preserved and names without one keep their shape
/// (`README` -> `README (1)`). Dotfiles keep their leading dot: `Path` treats
/// `.env` as a stem without extension, so it becomes `.env (1)` and not
/// ` (1).env`. An existing directory with the same name is a collision too:
/// copying a file onto a directory fails.
#[cfg(test)]
fn unique_dest_path(dir: &Path, file_name: &str) -> PathBuf {
    let mut counter = 0;
    loop {
        let candidate = unique_dest_candidate(dir, file_name, counter);
        if !path_is_taken(&candidate) {
            return candidate;
        }
        counter += 1;
    }
}

fn unique_dest_candidate(dir: &Path, file_name: &str, counter: u64) -> PathBuf {
    if counter == 0 {
        return dir.join(file_name);
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    dir.join(format!("{stem} ({counter}){extension}"))
}

fn copy_file_into_unique(dir: &Path, file_name: &str, src: &Path) -> std::io::Result<PathBuf> {
    let mut counter = 0;
    loop {
        let candidate = unique_dest_candidate(dir, file_name, counter);
        match copy_file_no_replace(src, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => counter += 1,
            Err(error) => return Err(error),
        }
    }
}

/// Opens a native file picker (multi-select), copies selected files into `dest_dir`.
/// Returns the list of filenames that were copied.
///
/// Files are never copied over an existing entry: a numeric suffix is added
/// instead, and the suffixed name is what gets returned (the
/// frontend invalidates its file cache with these names).
#[tauri::command]
pub async fn import_file_dialog(
    app: tauri::AppHandle,
    dest_dir: String,
) -> Result<Vec<String>, String> {
    let dest_pb = check_in_roots(&app, &dest_dir)?;

    let files = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.dialog.import_files"))
            .pick_files()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| i18n::t("backend.dialog.no_file_selected"))?;

    let mut imported = Vec::new();
    for src_path in &files {
        let name = src_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let dest_path = copy_file_into_unique(&dest_pb, &name, src_path).map_err(|e| {
            i18n::tf(
                "backend.fs.copy_failed",
                &[("name", &name), ("error", &e.to_string())],
            )
        })?;
        imported.push(
            dest_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        );
    }
    Ok(imported)
}

/// Opens a native image picker, copies the selected image into
/// `<project>/images/` (created if missing) and returns its relative path.
/// If a file with the same name already exists, a numeric suffix is added
/// (e.g. `image (1).png`).
#[tauri::command]
pub async fn import_image_dialog(
    app: tauri::AppHandle,
    project_path: String,
) -> Result<String, String> {
    let project_pb = check_in_roots(&app, &project_path)?;

    let file = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.dialog.choose_image"))
            .add_filter(
                i18n::t("backend.dialog.images_filter"),
                &["png", "jpg", "jpeg", "webp", "gif", "svg", "bmp", "ico"],
            )
            .pick_file()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| i18n::t("backend.dialog.no_image_selected"))?;

    let images_dir = project_pb.join("images");
    std::fs::create_dir_all(&images_dir).map_err(|e| e.to_string())?;

    let name = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    let dest_path = copy_file_into_unique(&images_dir, &name, &file).map_err(|e| {
        i18n::tf(
            "backend.fs.copy_failed",
            &[("name", &name), ("error", &e.to_string())],
        )
    })?;

    Ok(dest_path
        .strip_prefix(&project_pb)
        .unwrap_or(&dest_path)
        .to_string_lossy()
        .into_owned()
        // Normalize to forward slashes, see comment in `collect_entries`.
        .replace('\\', "/"))
}

/// Opens a native file picker (multi-select) without copying anything.
/// Returns the absolute paths of the selected files.
#[tauri::command]
pub async fn pick_files() -> Result<Vec<String>, String> {
    let files = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.dialog.select_files"))
            .pick_files()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| i18n::t("backend.dialog.no_file_selected"))?;

    for file in &files {
        register_granted_path(file);
    }

    Ok(files
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect())
}

/// Opens a native folder picker and copies the selected folder (keeping its
/// name) into `dest_dir`. Returns the name of the imported folder, suffixed
/// when an entry with that name already exists (the folder is never merged
/// into or copied over an existing one).
#[tauri::command]
pub async fn import_folder_dialog(
    app: tauri::AppHandle,
    dest_dir: String,
) -> Result<String, String> {
    let dest_pb = check_in_roots(&app, &dest_dir)?;

    let folder = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.dialog.import_folder"))
            .pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| i18n::t("backend.dialog.no_folder_selected"))?;

    copy_folder_into(&dest_pb, &folder)
}

/// Copies `folder` into `dest_dir` and returns the name it was copied under.
///
/// Never merges into an existing folder: `copy_dir_contents` overwrites every
/// file it finds under the same name, so an existing destination would lose
/// the project's version. A numeric suffix is added instead.
fn copy_folder_into(dest_dir: &Path, folder: &Path) -> Result<String, String> {
    let name = folder
        .file_name()
        .ok_or_else(|| i18n::t("backend.fs.invalid_folder_name"))?
        .to_string_lossy()
        .into_owned();
    let mut counter = 0;
    loop {
        let dest = unique_dest_candidate(dest_dir, &name, counter);
        match std::fs::create_dir(&dest) {
            Ok(()) => {
                if let Err(error) = copy_dir_recursive(folder, &dest) {
                    let _ = std::fs::remove_dir_all(&dest);
                    return Err(error);
                }
                return Ok(dest
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => counter += 1,
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Canonical form of a destination that may not exist yet.
///
/// `std::fs::canonicalize` fails on a missing path, but the inside-the-source
/// check must also catch a destination the copy itself is about to create
/// (e.g. importing `projet` into `projet/sous-dossier`). The deepest existing
/// ancestor is therefore canonicalized (symlinks resolved) and the missing
/// tail is re-appended.
fn canonical_destination(dest: &Path) -> Result<PathBuf, String> {
    if let Ok(canonical) = std::fs::canonicalize(dest) {
        return Ok(canonical);
    }
    let mut ancestor = dest.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !ancestor.exists() {
        let Some(name) = ancestor.file_name().map(|n| n.to_os_string()) else {
            break;
        };
        tail.push(name);
        if !ancestor.pop() {
            break;
        }
    }
    let mut canonical = std::fs::canonicalize(&ancestor).map_err(|e| {
        i18n::tf(
            "backend.fs.read_failed",
            &[
                ("path", &ancestor.display().to_string()),
                ("error", &e.to_string()),
            ],
        )
    })?;
    for name in tail.into_iter().rev() {
        canonical.push(name);
    }
    Ok(canonical)
}

/// Recursively copies a source directory into `dest` (which is created).
///
/// Symlinks are never followed: `entry.file_type()` reports the link itself,
/// unlike `Path::is_dir` which traverses it. A symlink can point anywhere on
/// disk (outside the copied tree, or back to an ancestor of it), so following
/// one could either copy unrelated host files or loop forever
/// (`ln -s . self`). This matches `app_paths::copy_missing` and
/// `collect_entries`.
///
/// A destination that is the source itself, or lives inside it, is rejected
/// before anything is written: importing a folder into one of its own
/// subfolders would otherwise copy the destination into itself forever.
pub(crate) fn copy_dir_recursive(src: &Path, dest: &Path) -> Result<(), String> {
    let src = std::fs::canonicalize(src).map_err(|e| {
        i18n::tf(
            "backend.fs.read_failed",
            &[
                ("path", &src.display().to_string()),
                ("error", &e.to_string()),
            ],
        )
    })?;
    let dest = canonical_destination(dest)?;
    if dest == src || dest.starts_with(&src) {
        return Err(i18n::t("backend.fs.copy_into_itself"));
    }
    copy_dir_contents(&src, &dest)
}

/// Copies the entries of `src` into `dest`, skipping every non-regular entry.
fn copy_dir_contents(src: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        // Reports the link itself without traversing it, so a symlinked
        // directory is detected before any recursion can happen.
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let target = dest.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_contents(&path, &target)?;
        } else if file_type.is_file() {
            std::fs::copy(&path, &target).map_err(|e| e.to_string())?;
        }
        // FIFOs, sockets and device nodes are skipped as well: copying them
        // would block forever or require privileges.
    }
    Ok(())
}

/// Opens a native single-file picker and replaces the content of `path`
/// with the chosen file (the target name/path is kept).
/// Returns the chosen file name, or an error if cancelled.
#[tauri::command]
pub async fn replace_file(app: tauri::AppHandle, path: String) -> Result<String, String> {
    let dest_pb = check_in_roots(&app, &path)?;

    let src = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.dialog.replace_file"))
            .pick_file()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| i18n::t("backend.dialog.no_file_selected"))?;

    let name = src
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    replace_file_from(&src, &dest_pb).map_err(|e| {
        i18n::tf(
            "backend.fs.replace_failed",
            &[("name", &name), ("error", &e)],
        )
    })?;
    Ok(name)
}

fn replace_file_from(src: &Path, dest: &Path) -> Result<(), String> {
    let same_path = matches!(
        (std::fs::canonicalize(src), std::fs::canonicalize(dest)),
        (Ok(src), Ok(dest)) if src == dest
    );
    #[cfg(unix)]
    let same_file = {
        use std::os::unix::fs::MetadataExt;
        same_path
            || matches!((std::fs::metadata(src), std::fs::metadata(dest)), (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino())
    };
    #[cfg(not(unix))]
    let same_file = same_path;
    if same_file {
        return Err("source and destination are the same file".to_string());
    }

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let name = dest
        .file_name()
        .ok_or_else(|| "destination has no filename".to_string())?
        .to_string_lossy();
    let (tmp_path, mut output) = loop {
        let candidate = dest.with_file_name(format!(
            ".{name}.replace-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    };

    let result = (|| {
        let mut input = std::fs::File::open(src)?;
        std::io::copy(&mut input, &mut output)?;
        // The replaced file keeps its own permissions, only its content changes.
        output.set_permissions(std::fs::metadata(dest)?.permissions())?;
        output.sync_all()?;
        std::fs::rename(&tmp_path, dest)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp_path);
    }
    result.map_err(|error| error.to_string())
}

/// Reveals a file or folder in the OS file manager.
#[tauri::command]
pub async fn reveal_in_file_manager(app: tauri::AppHandle, path: String) -> Result<(), String> {
    let path = check_in_roots(&app, &path)?;
    #[cfg(target_os = "linux")]
    {
        let target = if path.is_file() {
            path.parent().unwrap_or(&path).to_path_buf()
        } else {
            path.clone()
        };
        if portal::is_sandboxed() {
            // The sandbox path is a document-portal mount that the host can
            // browse, so the OpenURI portal opens the real location.
            portal::reveal_in_file_manager(&target).await
        } else {
            tauri::async_runtime::spawn_blocking(move || {
                std::process::Command::new("xdg-open")
                    .arg(&target)
                    .spawn()
                    .map_err(|e| e.to_string())?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        tauri::async_runtime::spawn_blocking(move || {
            #[cfg(target_os = "windows")]
            {
                let dir_arg = format!("/select,{}", path.display());
                std::process::Command::new("explorer")
                    .arg(&dir_arg)
                    .spawn()
                    .map_err(|e| e.to_string())?;
            }
            #[cfg(target_os = "macos")]
            {
                let res = if path.is_file() {
                    std::process::Command::new("open")
                        .arg("-R")
                        .arg(&path)
                        .spawn()
                } else {
                    std::process::Command::new("open").arg(&path).spawn()
                };
                res.map_err(|e| e.to_string())?;
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            {
                let _ = path;
                return Err(i18n::t("backend.fs.unsupported_os"));
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

/// Saves a `data:image/...;base64,...` payload as a file in `<project>/images/`
/// Returns the relative path to use in Typst (e.g. `images/pasted-123.png`)
#[tauri::command]
pub async fn save_data_image(
    app: tauri::AppHandle,
    project_path: String,
    data_url: String,
) -> Result<String, String> {
    use base64::Engine;
    use std::time::{SystemTime, UNIX_EPOCH};

    const PREFIX: &str = "data:image/";
    if !data_url.starts_with(PREFIX) {
        return Err(i18n::t("backend.fs.invalid_data_url"));
    }

    // Validate the project root before doing any work. The path is then
    // constrained to `<project>/images/...` so the scoping is preserved
    // by construction even if `project_path` were a symlink to /etc.
    let project_pb = check_in_roots(&app, &project_path)?;

    let remainder = &data_url[PREFIX.len()..];
    let (raw_ext, base64_payload) = remainder
        .split_once(";base64,")
        .ok_or_else(|| i18n::t("backend.fs.missing_base64"))?;

    if raw_ext.trim().is_empty() {
        return Err(i18n::t("backend.fs.missing_image_ext"));
    }

    let ext = match raw_ext.trim().to_ascii_lowercase().as_str() {
        "jpeg" => "jpg".to_string(),
        "svg+xml" => "svg".to_string(),
        other => other
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect(),
    };

    let cleaned_b64: String = base64_payload
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned_b64)
        .map_err(|e| i18n::tf("backend.fs.invalid_base64", &[("error", &e.to_string())]))?;

    let images_dir = project_pb.join("images");
    std::fs::create_dir_all(&images_dir).map_err(|e| e.to_string())?;

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();

    for idx in 0..1000 {
        let filename = if idx == 0 {
            format!("pasted-{ts}.{ext}")
        } else {
            format!("pasted-{ts}-{idx}.{ext}")
        };

        let full_path = images_dir.join(&filename);
        if !full_path.exists() {
            typst_ide_core::fs::write_atomic(&full_path, &bytes).map_err(|e| e.to_string())?;
            return Ok(format!("images/{filename}"));
        }
    }

    Err(i18n::t("backend.fs.no_unique_image_name"))
}
