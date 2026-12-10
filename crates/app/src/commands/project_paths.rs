// Compile-root resolution shared by the preview, PDF export and click-to-source
// commands.
//
// Without an open project the Typst world must NOT fall back to the process
// current directory (or the user's home): a document could then read files
// relative to wherever the app happened to be launched from. The app data
// directory is used instead, so preview, PDF export and click resolution all
// compile against the same, app-owned root.

use tauri::Manager;

/// Returns the directory the Typst world is rooted at.
///
/// The Rust-anchored project root (set by `activate_project` after the
/// previous project's autosave was flushed) wins when a project is open.
/// Otherwise the app data directory is used; it is
/// created on demand so the world can always read from it. If Tauri cannot
/// resolve the app data directory (e.g. no home directory), the system temp
/// directory is used as a last resort.
pub(crate) fn compile_root<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> std::path::PathBuf {
    if let Some(root) = crate::commands::fs::anchored_project_root(app) {
        return root;
    }
    match app.path().app_data_dir() {
        Ok(dir) => {
            // Best effort: an existing directory is enough, and if creation
            // fails the subsequent compile reports the real I/O error.
            let _ = std::fs::create_dir_all(&dir);
            dir
        }
        Err(_) => std::env::temp_dir(),
    }
}
