//! The project given on the command line: `typst-ide chapter.typ`, which is
//! what a double-click on a `.typ` file in the file manager runs, or
//! `typst-ide folder`.
//!
//! The path is granted like a folder picked in a dialog (the user chose it in
//! the file manager), then handed once to the main window, which opens it
//! through `open_project` and `activate_project` like any other project.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;

/// A project to open at startup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LaunchProject {
    /// The project folder.
    pub dir: String,
    /// Its main file when a `.typ` file was given. `None` for a folder:
    /// `open_project` chooses, as for a folder picked in a dialog.
    pub typ_file: Option<String>,
}

/// The launch project, until the main window takes it.
pub struct LaunchState(pub Mutex<Option<LaunchProject>>);

/// The first argument that is a `.typ` file or a folder. Options (`-...`),
/// other files and missing paths are ignored. A `.typ` file opens its folder
/// with the file as the main file, the folder `typst compile` uses as root.
pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Option<LaunchProject> {
    args.into_iter().find_map(|arg| {
        if arg.to_string_lossy().starts_with('-') {
            return None;
        }
        let path = full_path(Path::new(&arg))?;
        if path.is_dir() {
            return Some(LaunchProject {
                dir: path.to_str()?.to_owned(),
                typ_file: None,
            });
        }
        // `.typ` exactly, like the `.typ` files the rest of the app lists.
        let is_typ = path.extension().is_some_and(|ext| ext == "typ");
        if !is_typ || !path.is_file() {
            return None;
        }
        Some(LaunchProject {
            dir: path.parent()?.to_str()?.to_owned(),
            typ_file: Some(path.file_name()?.to_str()?.to_owned()),
        })
    })
}

/// The absolute path of an existing `path`, without `..`: the sandbox refuses
/// a path with `..` in it. `canonicalize` would give `\\?\C:\...` on Windows,
/// where the frontend joins paths with `/`, and where `absolute` already
/// removes the `..`.
fn full_path(path: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    let full = std::path::absolute(path).ok().filter(|p| p.exists());
    #[cfg(not(windows))]
    let full = std::fs::canonicalize(path).ok();
    full
}

/// Hands the launch project to the main window, once: reloading the window
/// does not open it again.
#[tauri::command]
pub fn take_launch_project(state: tauri::State<'_, LaunchState>) -> Option<LaunchProject> {
    state.0.lock().ok()?.take()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&Path]) -> Vec<OsString> {
        list.iter().map(|p| p.as_os_str().to_owned()).collect()
    }

    fn full(path: &Path) -> String {
        full_path(path).unwrap().to_str().unwrap().to_owned()
    }

    #[test]
    fn a_typ_file_opens_its_folder_with_it_as_main_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("report.typ");
        std::fs::write(&file, "= Report").unwrap();

        assert_eq!(
            from_args(args(&[&file])),
            Some(LaunchProject {
                dir: full(dir.path()),
                typ_file: Some("report.typ".into()),
            })
        );
    }

    #[test]
    fn a_folder_opens_as_the_project() {
        let dir = tempfile::tempdir().unwrap();

        assert_eq!(
            from_args(args(&[dir.path()])),
            Some(LaunchProject {
                dir: full(dir.path()),
                typ_file: None,
            })
        );
    }

    #[test]
    fn options_other_files_and_missing_paths_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, "").unwrap();
        let upper = dir.path().join("UPPER.TYP");
        std::fs::write(&upper, "").unwrap();
        let missing = dir.path().join("missing.typ");
        let file = dir.path().join("main.typ");
        std::fs::write(&file, "").unwrap();

        assert_eq!(
            from_args(args(&[Path::new("--verbose"), &notes, &upper, &missing])),
            None
        );
        assert_eq!(
            from_args(args(&[Path::new("-v"), &notes, &missing, &file])),
            Some(LaunchProject {
                dir: full(dir.path()),
                typ_file: Some("main.typ".into()),
            })
        );
        assert_eq!(from_args(Vec::new()), None);
    }

    #[test]
    fn parent_folder_segments_are_resolved() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let file = dir.path().join("main.typ");
        std::fs::write(&file, "").unwrap();

        let launch = from_args(args(&[&dir.path().join("sub/../main.typ")])).unwrap();
        assert_eq!(launch.dir, full(dir.path()));
        assert!(!launch.dir.contains(".."));
    }
}
