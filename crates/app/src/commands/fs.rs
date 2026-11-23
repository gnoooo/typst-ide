// File system / project management commands

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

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
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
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
    if portal::is_sandboxed() {
        if is_sandbox_mount(dir) {
            return Ok(());
        }
        return Err(format!(
            "Dossier non autorisé : {}. Sélectionnez-le avec le sélecteur de dossiers.",
            dir.display()
        ));
    }
    Err(format!(
        "Dossier non autorisé : {}. Sélectionnez-le avec le sélecteur de dossiers.",
        dir.display()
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
        return Err("Empty path".to_string());
    }

    // `..` escapes are rejected up front: for a not-yet-existing target the
    // deepest existing ancestor may still be inside a root while the raw tail
    // re-appended below contains `..`, which the OS would then resolve
    // outside the roots when the caller creates/writes the path.
    if has_parent_dir(path) {
        let display = path.to_string_lossy().into_owned();
        return Err(format!(
            "Path '{display}' contains a parent-directory component"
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
        return Err(format!("Path '{display}' is outside the allowed roots"));
    }

    // The target does not exist yet (about to be created). Resolve the
    // deepest ancestor that exists and require IT to be inside a root,
    // comparing the raw lexical path could be tricked by a symlink
    // component (e.g. `projet/lien -> /outside`).
    // The returned path is the canonical ancestor plus the remaining
    // components, so callers can safely use it as the real write target
    // (the leaf would otherwise be silently dropped).
    let mut ancestor = path.to_path_buf();
    while !ancestor.exists() && ancestor.pop() {}
    if let Ok(canonical) = std::fs::canonicalize(&ancestor) {
        for root in roots {
            if let Ok(canon_root) = std::fs::canonicalize(root)
                && canonical.starts_with(&canon_root)
            {
                let tail = path
                    .strip_prefix(&ancestor)
                    .unwrap_or(std::path::Path::new(""));
                return Ok(canonical.join(tail));
            }
        }
    }
    let display = path.to_string_lossy().into_owned();
    Err(format!("Path '{display}' is outside the allowed roots"))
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
        .map_err(|_| "Chemin non UTF-8".to_string())
}

fn path_components(name: &str) -> impl Iterator<Item = &str> {
    name.split(['/', '\\']).filter(|s| !s.is_empty())
}

/// Rejects names that would escape the parent directory when joined to it (`..`, absolute paths, embedded separators).
/// Mirrors the frontend `INVALID_NAME` regex but rejects `..` which the regex lets through.
pub fn validate_name_segment(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(format!("Invalid name '{name}'"));
    }
    if path_components(name).count() != 1 {
        return Err(format!("Name '{name}' must not contain path separators"));
    }
    for c in name.chars() {
        if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\0') {
            return Err(format!("Name '{name}' contains a forbidden character"));
        }
    }
    Ok(())
}

/// Opens a native folder picker dialog and returns the selected path, or `null` if cancelled
#[tauri::command]
pub async fn open_folder_dialog() -> Option<String> {
    let picked = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Sélectionner un dossier")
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
    std::fs::create_dir_all(&project_path).map_err(|e| e.to_string())?;
    let typ_path = project_path.join("main.typ");
    if !typ_path.exists() {
        typst_ide_core::fs::write_atomic(&typ_path, content.as_deref().unwrap_or("").as_bytes())
            .map_err(|e| e.to_string())?;
    }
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

#[derive(Serialize)]
pub struct ProjectInfo {
    name: String,
    path: String,
    typ_file: String,
    content: String,
}

/// Opens an existing project directory: finds a `.typ` file (preferring
/// `main.typ` when present) and returns its content.
///
/// Does all validation/IO but does NOT change the anchored project root: the
/// frontend must be able to flush the previous project's pending autosave
/// (checked against the old root) before switching. It then calls
/// `activate_project`. A failed open therefore leaves the sandbox untouched.
#[tauri::command]
pub async fn open_project<R: tauri::Runtime + 'static>(
    app: tauri::AppHandle<R>,
    dir_path: String,
) -> Result<ProjectInfo, String> {
    let dir = std::path::PathBuf::from(&dir_path);
    ensure_project_dir_allowed(&app, &dir)?;
    let entries = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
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
    let Some(typ_path) = typ_path else {
        return Err("Aucun fichier .typ trouvé dans ce dossier.".to_string());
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

/// Anchors the project root after the frontend flushed the previous project's
/// pending autosave. `open_project` / `create_project` only validate and do
/// their IO; the root is switched here, as the last step of a project switch.
/// The grant check is re-run so a forged invoke cannot anchor an arbitrary
/// folder without a picker grant (or a history re-grant).
#[tauri::command]
pub async fn activate_project(
    app: tauri::AppHandle,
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

#[tauri::command]
pub fn read_file(app: tauri::AppHandle, path: String) -> Result<String, String> {
    let path = check_in_roots(&app, &path)?;
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

/// Writes `content` to the file at `path`, creating intermediate directories if needed
#[tauri::command]
pub async fn save_file(app: tauri::AppHandle, path: String, content: String) -> Result<(), String> {
    let path = check_in_roots(&app, &path)?;
    typst_ide_core::fs::write_atomic(path, content.as_bytes()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_file(
    app: tauri::AppHandle,
    old_path: String,
    new_path: String,
) -> Result<(), String> {
    let old_path = check_in_roots(&app, &old_path)?;
    let new_path = check_in_roots(&app, &new_path)?;
    std::fs::rename(&old_path, &new_path).map_err(|e| e.to_string())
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
#[tauri::command]
pub fn list_directory(app: tauri::AppHandle, dir_path: String) -> Result<Vec<FileEntry>, String> {
    let root = check_in_roots(&app, &dir_path)?;
    if !root.is_dir() {
        return Err("Le chemin n'est pas un dossier.".to_string());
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
    use super::FileEntry;
    use tauri::Manager;

    /// Mock app carrying the FS anchors used by the sandbox tests below.
    fn mock_app() -> tauri::App<tauri::test::MockRuntime> {
        tauri::test::mock_builder()
            .manage(crate::state::ProjectRootState(std::sync::Mutex::new(None)))
            .manage(crate::state::PdfExportPathState(std::sync::Mutex::new(
                None,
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
        ));
        assert!(result.is_err(), "a folder without `.typ` must fail to open");
        assert_eq!(
            super::anchored_project_root(app.handle()),
            anchored,
            "a failed open must leave the previous project root anchored"
        );
    }
}

/// Creates a directory (including parents if needed)
#[tauri::command]
pub fn create_dir(app: tauri::AppHandle, dir_path: String) -> Result<(), String> {
    let dir_path = check_in_roots(&app, &dir_path)?;
    std::fs::create_dir_all(dir_path).map_err(|e| e.to_string())
}

/// Deletes a file or directory (recursively)
#[tauri::command]
pub fn delete_file_or_dir(app: tauri::AppHandle, path: String) -> Result<(), String> {
    let p = check_in_roots(&app, &path)?;
    if p.is_dir() {
        std::fs::remove_dir_all(p).map_err(|e| e.to_string())
    } else {
        std::fs::remove_file(p).map_err(|e| e.to_string())
    }
}

/// Computes the FNV-1a 32-bit hash of a file's content (hex, 8 chars).
/// Matches the JS implementation in `frontend/src/js/file-hash.js`.
/// Used to detect external modifications of the file being edited;
/// 32 bits are plenty for a couple of candidate states.
#[tauri::command]
pub fn file_hash(app: tauri::AppHandle, path: String) -> Result<String, String> {
    let path = check_in_roots(&app, &path)?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let mut hash: u32 = 0x811c9dc5;
    for &b in &bytes {
        hash = (hash ^ b as u32).wrapping_mul(0x01000193);
    }
    Ok(format!("{hash:08x}"))
}

/// Reads an image file and returns it as a base64 data URL
#[tauri::command]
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

/// Opens a native file picker (multi-select), copies selected files into `dest_dir`.
/// Returns the list of filenames that were copied.
#[tauri::command]
pub async fn import_file_dialog(
    app: tauri::AppHandle,
    dest_dir: String,
) -> Result<Vec<String>, String> {
    let dest_pb = check_in_roots(&app, &dest_dir)?;

    let files = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Importer des fichiers")
            .pick_files()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "Aucun fichier sélectionné.".to_string())?;

    let mut imported = Vec::new();
    for src_path in &files {
        let name = src_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let dest_path = dest_pb.join(&name);
        std::fs::copy(src_path, &dest_path)
            .map_err(|e| format!("Impossible de copier {} : {}", name, e))?;
        imported.push(name);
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
            .set_title("Choisir une image")
            .add_filter(
                "Images",
                &["png", "jpg", "jpeg", "webp", "gif", "svg", "bmp", "ico"],
            )
            .pick_file()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "Aucune image sélectionnée.".to_string())?;

    let images_dir = project_pb.join("images");
    std::fs::create_dir_all(&images_dir).map_err(|e| e.to_string())?;

    let name = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    let mut dest_path = images_dir.join(&name);
    let mut counter = 1;
    while dest_path.exists() {
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let ext = file.extension().unwrap_or_default().to_string_lossy();
        dest_path = images_dir.join(format!("{stem} ({counter}).{ext}"));
        counter += 1;
    }

    std::fs::copy(&file, &dest_path).map_err(|e| format!("Impossible de copier {name} : {e}"))?;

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
            .set_title("Sélectionner des fichiers")
            .pick_files()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "Aucun fichier sélectionné.".to_string())?;

    for file in &files {
        register_granted_path(file);
    }

    Ok(files
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect())
}

/// Opens a native folder picker and copies the selected folder (keeping its
/// name) into `dest_dir`. Returns the name of the imported folder.
#[tauri::command]
pub async fn import_folder_dialog(
    app: tauri::AppHandle,
    dest_dir: String,
) -> Result<String, String> {
    let dest_pb = check_in_roots(&app, &dest_dir)?;

    let folder = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Importer un dossier")
            .pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "Aucun dossier sélectionné.".to_string())?;

    let name = folder
        .file_name()
        .ok_or_else(|| "Nom de dossier invalide.".to_string())?
        .to_string_lossy()
        .into_owned();
    copy_dir_recursive(&folder, &dest_pb.join(&name))?;
    Ok(name)
}

/// Recursively copies a source directory into `dest` (which is created).
pub(crate) fn copy_dir_recursive(
    src: &std::path::Path,
    dest: &std::path::Path,
) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let target = dest.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            std::fs::copy(&path, &target).map_err(|e| e.to_string())?;
        }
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
            .set_title("Remplacer le fichier")
            .pick_file()
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "Aucun fichier sélectionné.".to_string())?;

    let name = src
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    std::fs::copy(&src, &dest_pb)
        .map_err(|e| format!("Impossible de remplacer {} : {}", name, e))?;
    Ok(name)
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
                return Err("Système d'exploitation non supporté.".to_string());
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
        return Err("Format invalide: image data URL attendue".to_string());
    }

    // Validate the project root before doing any work. The path is then
    // constrained to `<project>/images/...` so the scoping is preserved
    // by construction even if `project_path` were a symlink to /etc.
    let project_pb = check_in_roots(&app, &project_path)?;

    let remainder = &data_url[PREFIX.len()..];
    let (raw_ext, base64_payload) = remainder
        .split_once(";base64,")
        .ok_or_else(|| "Format invalide: ';base64,' manquant".to_string())?;

    if raw_ext.trim().is_empty() {
        return Err("Format invalide: extension image manquante".to_string());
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
        .map_err(|e| format!("Base64 invalide: {e}"))?;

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

    Err("Impossible de créer un nom de fichier unique pour l'image".to_string())
}
