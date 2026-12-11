// Configuration export/import commands
//
// The whole user configuration (editor/UI preferences, markers, notes,
// history and local templates) can be dumped into a single JSON file and
// re-imported into another installation.
//
// File format:
//   {
//     "format": "typst-ide-config",
//     "formatVersion": 1,
//     "appVersion": "...",
//     "exportedAt": "...",
//     "settings": { "<localStorage key>": <value>, ... },
//     "notes": [...],
//     "history": [...],
//     "templates": { "<name>": { "<relative path>": { "encoding": "utf8"|"base64", "content": "..." } } }
//   }
//
// Importing is incremental and never destructive: notes/history are merged
// with INSERT OR IGNORE, template files that already exist are skipped, and
// unknown settings keys are ignored.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use base64::Engine as _;

use super::templates::{templates_root, validate_template_name};
use crate::i18n;
use crate::state::{HistoryDbState, NotesDbState};
use typst_ide_core::database::{
    history_db::{self, HistoryImport},
    notes_db::{self, NoteImport},
};

#[derive(serde::Serialize)]
pub struct ExportData {
    pub notes: Vec<typst_ide_core::database::notes_db::Note>,
    pub history: Vec<history_db::HistoryEntry>,
    pub templates: HashMap<String, HashMap<String, EncodedFile>>,
}

/// A single template file: text files are exported as plain UTF-8, binary
/// files (images, fonts) as base64.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct EncodedFile {
    pub encoding: String,
    pub content: String,
}

#[derive(serde::Serialize)]
pub struct TemplateImportSummary {
    pub templates_created: usize,
    pub files_written: usize,
    pub files_skipped: usize,
}

/// Opens a "save" dialog and writes the given payload to the chosen file.
/// Returns `Ok(None)` when the user cancels.
#[tauri::command]
pub async fn export_config(payload: String) -> Result<Option<String>, String> {
    let path = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.config.export_title"))
            .add_filter(i18n::t("backend.config.filter"), &["json"])
            .set_file_name("typst-ide-config.json")
            .save_file()
    })
    .await
    .map_err(|e| e.to_string())?
    .map(|p| p.to_string_lossy().into_owned());

    let path = match path {
        Some(p) => p,
        None => return Ok(None),
    };

    write_export_file(Path::new(&path), &payload)?;
    Ok(Some(path))
}

/// Writes the export payload through the crash-safe helper: the content goes to
/// a sibling temp file that is atomically renamed over the target, so a crash
/// mid-write leaves either the previous or the new complete file and can never
/// truncate an existing configuration.
fn write_export_file(path: &Path, payload: &str) -> Result<(), String> {
    typst_ide_core::fs::write_atomic(path, payload.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Opens an "open" dialog and returns the raw content of the chosen file.
/// Returns `Ok(None)` when the user cancels.
#[tauri::command]
pub async fn import_config() -> Result<Option<String>, String> {
    let path = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.config.import_title"))
            .add_filter(i18n::t("backend.config.filter"), &["json"])
            .pick_file()
    })
    .await
    .map_err(|e| e.to_string())?
    .map(|p| p.to_string_lossy().into_owned());

    let path = match path {
        Some(p) => p,
        None => return Ok(None),
    };

    let content = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    Ok(Some(content))
}

/// Collects everything the export file will contain: notes, history entries
/// and the whole local templates tree.
#[tauri::command(async)]
pub fn collect_export_data(
    notes_state: tauri::State<'_, NotesDbState>,
    history_state: tauri::State<'_, HistoryDbState>,
    app: tauri::AppHandle,
) -> Result<ExportData, String> {
    // Always lock the history database before the notes one (same order as
    // the import/delete commands) so concurrent commands cannot deadlock.
    let history_conn = history_state.0.lock().map_err(|e| e.to_string())?;
    let history = history_db::get_history(&history_conn).map_err(|e| e.to_string())?;

    let notes_conn = notes_state.0.lock().map_err(|e| e.to_string())?;
    let notes = notes_db::get_all_notes(&notes_conn).map_err(|e| e.to_string())?;

    let templates = read_templates_tree(&app)?;

    Ok(ExportData {
        notes,
        history,
        templates,
    })
}

/// Imports exported notes (merged: existing ids are skipped).
///
/// The imported notes carry the project ids of the exporting installation,
/// which may predate the path normalization (raw-string hash) or come from the
/// canonicalizing version. They are re-linked right away against the project
/// paths known to the history database, so the notes are visible without
/// waiting for a restart (the startup migration only runs once per database).
#[tauri::command(async)]
pub fn import_notes_data(
    state: tauri::State<'_, NotesDbState>,
    history_state: tauri::State<'_, HistoryDbState>,
    notes: Vec<NoteImport>,
) -> Result<usize, String> {
    // Lock order (history, then notes) is shared with `delete_history_entry`
    // and `import_history_data`, so parallel imports cannot deadlock.
    let history_conn = history_state.0.lock().map_err(|e| e.to_string())?;
    let notes_conn = state.0.lock().map_err(|e| e.to_string())?;
    import_notes_with_history(&notes_conn, &history_conn, &notes)
}

/// Inserts the notes, then re-links the ones written under an older project id.
///
/// The history paths are read after the insert (while the history lock is
/// still held): a parallel `import_history_data` either committed before this
/// point and is seen here, or sees these notes in its own re-link pass.
fn import_notes_with_history(
    notes_conn: &rusqlite::Connection,
    history_conn: &rusqlite::Connection,
    notes: &[NoteImport],
) -> Result<usize, String> {
    let inserted = notes_db::import_notes(notes_conn, notes).map_err(|e| e.to_string())?;

    let paths: Vec<String> = history_db::get_history(history_conn)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    notes_db::migrate_project_ids(notes_conn, &paths).map_err(|e| e.to_string())?;

    Ok(inserted)
}

/// Imports exported history entries (merged: existing ids/paths are skipped).
///
/// Re-links the notes of the imported projects that were still stored under an
/// older id, so an imported configuration is immediately usable.
#[tauri::command(async)]
pub fn import_history_data(
    state: tauri::State<'_, HistoryDbState>,
    notes_state: tauri::State<'_, NotesDbState>,
    entries: Vec<HistoryImport>,
) -> Result<usize, String> {
    let history_conn = state.0.lock().map_err(|e| e.to_string())?;
    let notes_conn = notes_state.0.lock().map_err(|e| e.to_string())?;
    import_history_with_notes(&history_conn, &notes_conn, &entries)
}

/// Inserts the history entries and re-links the notes of their project paths.
fn import_history_with_notes(
    history_conn: &rusqlite::Connection,
    notes_conn: &rusqlite::Connection,
    entries: &[HistoryImport],
) -> Result<usize, String> {
    let inserted = history_db::import_history(history_conn, entries).map_err(|e| e.to_string())?;

    let paths: Vec<String> = entries.iter().map(|entry| entry.path.clone()).collect();
    notes_db::migrate_project_ids(notes_conn, &paths).map_err(|e| e.to_string())?;

    Ok(inserted)
}

/// Imports exported templates. Template names and file paths are validated
/// (no traversal, no absolute paths); files that already exist are skipped,
/// so nothing already present is ever overwritten.
#[tauri::command(async)]
pub fn import_templates_data(
    app: tauri::AppHandle,
    templates: HashMap<String, HashMap<String, EncodedFile>>,
) -> Result<TemplateImportSummary, String> {
    let root = templates_root(&app)?;
    super::fs::check_in_roots(&app, &root.to_string_lossy())?;
    let mut summary = TemplateImportSummary {
        templates_created: 0,
        files_written: 0,
        files_skipped: 0,
    };

    for (name, files) in templates {
        validate_template_name(&name)?;
        let dir = root.join(&name);
        if !dir.exists() {
            std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
            summary.templates_created += 1;
        }
        for (rel, file) in files {
            match import_template_file(&dir, &rel, &file) {
                Ok(written) => {
                    summary.files_written += written;
                    if written == 0 {
                        summary.files_skipped += 1;
                    }
                }
                // A single malicious/invalid entry must not abort the whole
                // import: skip it, the summary lets the user notice.
                Err(_) => summary.files_skipped += 1,
            }
        }
    }

    Ok(summary)
}

// ###########################################################
// Helpers

/// Recursively reads the templates tree as `{name: {rel-path: EncodedFile}}`.
fn read_templates_tree(
    app: &tauri::AppHandle,
) -> Result<HashMap<String, HashMap<String, EncodedFile>>, String> {
    let root = templates_root(app)?;
    let mut out = HashMap::new();
    for entry in std::fs::read_dir(&root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let mut files = HashMap::new();
        collect_template_files(&path, &path, &mut files)?;
        if !files.is_empty() {
            out.insert(name, files);
        }
    }
    Ok(out)
}

/// Recursively walks `dir`, filling `files` with relative (forward-slash) paths.
fn collect_template_files(
    root: &Path,
    dir: &Path,
    files: &mut HashMap<String, EncodedFile>,
) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if file_type.is_dir() {
            collect_template_files(root, &path, files)?;
        } else if file_type.is_file() {
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            let file = match String::from_utf8(bytes) {
                Ok(text) => EncodedFile {
                    encoding: "utf8".to_string(),
                    content: text,
                },
                Err(raw) => EncodedFile {
                    encoding: "base64".to_string(),
                    content: base64::engine::general_purpose::STANDARD.encode(raw.into_bytes()),
                },
            };
            files.insert(rel, file);
        }
    }
    Ok(())
}

/// Writes a single imported template file under `dir`.
/// Returns 1 when written, 0 when skipped because the file already exists.
fn import_template_file(dir: &Path, rel: &str, file: &EncodedFile) -> Result<usize, String> {
    let dest = resolve_relative(dir, rel)?;
    if std::fs::symlink_metadata(&dest).is_ok() {
        return Ok(0);
    }

    ensure_no_symlink_parents(dir, &dest)?;

    let content = match file.encoding.as_str() {
        "utf8" => file.content.as_bytes().to_vec(),
        "base64" => base64::engine::general_purpose::STANDARD
            .decode(&file.content)
            .map_err(|_| i18n::tf("backend.templates.invalid_base64", &[("rel", rel)]))?,
        other => {
            return Err(i18n::tf(
                "backend.templates.unknown_encoding",
                &[("encoding", other), ("rel", rel)],
            ));
        }
    };

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        super::fs::assert_within(parent, &[dir])?;
    }
    ensure_no_symlink_parents(dir, &dest)?;
    let mut output = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(0),
        Err(error) => return Err(error.to_string()),
    };
    std::io::Write::write_all(&mut output, &content).map_err(|e| e.to_string())?;
    Ok(1)
}

fn ensure_no_symlink_parents(root: &Path, dest: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(root).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return Err(format!("symlinked template root: {}", root.display()));
    }
    let parent = dest
        .parent()
        .ok_or_else(|| "missing destination parent".to_string())?;
    let relative = parent.strip_prefix(root).map_err(|e| e.to_string())?;
    let mut current = root.to_path_buf();
    for component in std::iter::once(std::path::Component::CurDir).chain(relative.components()) {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(name) => {
                current.push(name);
                if std::fs::symlink_metadata(&current)
                    .is_ok_and(|metadata| metadata.file_type().is_symlink())
                {
                    return Err(format!("symlinked template parent: {}", current.display()));
                }
            }
            _ => return Err("invalid template parent".to_string()),
        }
    }
    Ok(())
}

/// Joins `rel` (forward-slash separated, may contain subdirectories) onto
/// `dir`, rejecting traversal (`..`), empty segments and absolute paths.
fn resolve_relative(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut dest = dir.to_path_buf();
    for segment in rel.split(['/', '\\']) {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(i18n::tf("backend.templates.invalid_path", &[("rel", rel)]));
        }
        if Path::new(segment).components().count() != 1
            || !matches!(
                Path::new(segment).components().next(),
                Some(Component::Normal(_))
            )
        {
            return Err(i18n::tf("backend.templates.invalid_path", &[("rel", rel)]));
        }
        dest.push(segment);
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_export_file_writes_and_fully_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("typst-ide-config.json");

        write_export_file(&path, r#"{"format":"typst-ide-config"}"#).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"format":"typst-ide-config"}"#
        );

        // A longer payload replaces the previous file entirely...
        let longer = format!(r#"{{"padding":"{}"}}"#, "x".repeat(4096));
        write_export_file(&path, &longer).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), longer);
        // ...and so does a shorter one: no tail of the old content survives.
        write_export_file(&path, "{}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");

        // The atomic writer renames its temp file: no `.tmp-*` sibling remains.
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|name| !name.contains(".tmp-")),
            "leftover temp file in {names:?}"
        );
        assert_eq!(names, vec!["typst-ide-config.json".to_string()]);
    }

    #[test]
    fn template_export_keeps_nested_paths_and_same_named_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("chapters")).unwrap();
        std::fs::create_dir_all(dir.path().join("appendix")).unwrap();
        std::fs::write(dir.path().join("chapters/intro.typ"), "chapter").unwrap();
        std::fs::write(dir.path().join("appendix/intro.typ"), "appendix").unwrap();

        let mut files = HashMap::new();
        collect_template_files(dir.path(), dir.path(), &mut files).unwrap();

        assert_eq!(files["chapters/intro.typ"].content, "chapter");
        assert_eq!(files["appendix/intro.typ"].content, "appendix");
    }

    #[cfg(unix)]
    #[test]
    fn template_export_skips_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.typ"), "secret").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("linked-dir")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.typ"),
            dir.path().join("linked-file.typ"),
        )
        .unwrap();

        let mut files = HashMap::new();
        collect_template_files(dir.path(), dir.path(), &mut files).unwrap();

        assert!(files.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn template_import_refuses_symlinked_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("linked")).unwrap();
        let file = EncodedFile {
            encoding: "utf8".into(),
            content: "must not escape".into(),
        };

        assert!(import_template_file(dir.path(), "linked/escape.typ", &file).is_err());
        assert!(!outside.path().join("escape.typ").exists());
    }

    // ###########################################################
    // Import: re-link the project ids of the imported rows

    use std::sync::Mutex;

    use tauri::Manager;

    /// Mock Tauri app with in-memory notes/history databases.
    fn mock_db_app() -> tauri::App<tauri::test::MockRuntime> {
        let notes = notes_db::init_db(":memory:").unwrap();
        let history = history_db::init_db(":memory:").unwrap();

        tauri::test::mock_builder()
            .manage(NotesDbState(Mutex::new(notes)))
            .manage(HistoryDbState(Mutex::new(history)))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap()
    }

    /// The id an older version stored for `path` (raw-string hash). The
    /// normalized id is always present in `project_ids_for_path`; the other
    /// entry is the legacy one for a path with a trailing slash.
    fn legacy_id(path: &str) -> String {
        let normalized = notes_db::project_id_from_path(path);
        notes_db::project_ids_for_path(path)
            .into_iter()
            .find(|id| id != &normalized)
            .expect("a trailing slash must give a distinct legacy id")
    }

    #[test]
    fn imported_notes_are_relinked_to_the_normalized_project_id() {
        let app = mock_db_app();
        let dir = tempfile::tempdir().unwrap();
        let path = format!("{}/", dir.path().display());
        let normalized = notes_db::project_id_from_path(&path);
        let stale = legacy_id(&path);

        // The history knows the project (the same configuration import brings
        // the matching history entry).
        crate::commands::db::add_history_entry(
            app.state::<HistoryDbState>(),
            "Project".into(),
            path.clone(),
        )
        .unwrap();

        // The exported note still carries the pre-normalization id.
        let imported = import_notes_data(
            app.state::<NotesDbState>(),
            app.state::<HistoryDbState>(),
            vec![NoteImport {
                id: "n1".into(),
                title: "Imported".into(),
                content: "c".into(),
                scope: "project".into(),
                project_id: Some(stale.clone()),
            }],
        )
        .unwrap();
        assert_eq!(imported, 1);

        // Visible immediately, without waiting for a restart.
        let notes =
            crate::commands::db::get_project_notes(app.state::<NotesDbState>(), path.clone())
                .unwrap();
        assert_eq!(notes.len(), 1, "the imported note must be re-linked");
        assert_eq!(notes[0].project_id.as_deref(), Some(normalized.as_str()));

        let notes_conn = app.state::<NotesDbState>();
        let conn = notes_conn.0.lock().unwrap();
        assert!(
            notes_db::get_project_notes(&conn, &stale)
                .unwrap()
                .is_empty(),
            "no note may stay under the legacy id"
        );
    }

    #[test]
    fn imported_history_relinks_notes_already_in_the_database() {
        let app = mock_db_app();
        let dir = tempfile::tempdir().unwrap();
        let path = format!("{}/", dir.path().display());
        let normalized = notes_db::project_id_from_path(&path);
        let stale = legacy_id(&path);

        // A note imported before this fix is still stored under the legacy id,
        // and the history does not know the project yet.
        crate::commands::db::add_note(
            app.state::<NotesDbState>(),
            "Old".into(),
            "c".into(),
            "project".into(),
            Some(stale.clone()),
        )
        .unwrap();

        let imported = import_history_data(
            app.state::<HistoryDbState>(),
            app.state::<NotesDbState>(),
            vec![HistoryImport {
                id: "h1".into(),
                name: "Project".into(),
                path: path.clone(),
            }],
        )
        .unwrap();
        assert_eq!(imported, 1);

        let notes =
            crate::commands::db::get_project_notes(app.state::<NotesDbState>(), path.clone())
                .unwrap();
        assert_eq!(
            notes.len(),
            1,
            "the imported project must re-link its notes"
        );
        assert_eq!(notes[0].project_id.as_deref(), Some(normalized.as_str()));
    }
}
