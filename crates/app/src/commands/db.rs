// Database commands: notes and history

use crate::i18n;
use crate::state::{HistoryDbState, NotesDbState};
use typst_ide_core::database::{
    history_db::{self},
    notes_db::{self, Note},
};

// ####################################################
// Notes

/// Adds a note to the database
#[tauri::command(async)]
pub fn add_note(
    state: tauri::State<'_, NotesDbState>,
    title: String,
    content: String,
    scope: String,
    project_id: Option<String>,
) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    notes_db::add_note(&conn, &title, &content, &scope, project_id.as_deref())
        .map_err(|e| e.to_string())
}

/// Returns all notes
#[tauri::command(async)]
pub fn get_all_notes(state: tauri::State<'_, NotesDbState>) -> Result<Vec<Note>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    notes_db::get_all_notes(&conn).map_err(|e| e.to_string())
}

/// Returns all global notes (not linked to a project)
#[tauri::command(async)]
pub fn get_global_notes(state: tauri::State<'_, NotesDbState>) -> Result<Vec<Note>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    notes_db::get_global_notes(&conn).map_err(|e| e.to_string())
}

/// Returns all notes linked to a project path
#[tauri::command(async)]
pub fn get_project_notes(
    state: tauri::State<'_, NotesDbState>,
    project_path: String,
) -> Result<Vec<Note>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let project_id = notes_db::project_id_from_path(&project_path);
    notes_db::get_project_notes(&conn, &project_id).map_err(|e| e.to_string())
}

/// Get the hash of a project path to use as a project ID in the database
#[tauri::command]
pub fn get_current_project_id(project_path: String) -> String {
    notes_db::project_id_from_path(&project_path)
}

/// Deletes a note by its ID
#[tauri::command(async)]
pub fn delete_note(state: tauri::State<'_, NotesDbState>, note_id: String) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    notes_db::delete_note(&conn, &note_id).map_err(|e| e.to_string())
}

/// Updates a note by its ID
#[tauri::command(async)]
pub fn update_note(
    state: tauri::State<'_, NotesDbState>,
    note_id: String,
    title: String,
    content: String,
    scope: String,
    project_id: Option<String>,
) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    notes_db::update_note(
        &conn,
        &note_id,
        &title,
        &content,
        &scope,
        project_id.as_deref(),
    )
    .map_err(|e| match &e {
        rusqlite::Error::QueryReturnedNoRows => i18n::t("backend.notes.not_found"),
        _ => e.to_string(),
    })
}

/// ################################################
/// History DB

#[tauri::command(async)]
pub fn add_history_entry(
    state: tauri::State<'_, HistoryDbState>,
    name: String,
    path: String,
) -> Result<bool, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let inserted = history_db::add_entry(&conn, &name, &path, false).map_err(|e| e.to_string())?;
    Ok(inserted)
}

#[tauri::command(async)]
pub fn get_history(
    state: tauri::State<'_, HistoryDbState>,
) -> Result<Vec<history_db::HistoryEntry>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    history_db::get_history(&conn).map_err(|e| e.to_string())
}

/// Deletes a history entry and, because removing a project from the app
/// must not leave its notes behind, every project-scoped note of it
///
/// The notes may have been stored under any id this project ever had: the
/// normalized one, the legacy raw-string hash (before the path normalization)
/// or the canonical-path hash (the canonicalizing version). All of them are
/// purged, so deleting a project whose folder is already gone (the path then
/// canonicalizes differently, or not at all) cannot orphan its notes.
#[tauri::command(async)]
pub fn delete_history_entry(
    history_state: tauri::State<'_, HistoryDbState>,
    notes_state: tauri::State<'_, NotesDbState>,
    id: String,
) -> Result<(), String> {
    let history_conn = history_state.0.lock().map_err(|e| e.to_string())?;
    let notes_conn = notes_state.0.lock().map_err(|e| e.to_string())?;
    delete_entry_with_notes(&history_conn, &notes_conn, &id).map_err(|e| e.to_string())
}

/// The history row is deleted inside a transaction that only commits once the
/// notes are gone: if the notes deletion fails, the entry stays in the history
/// (the user can retry) instead of a project whose notes silently vanished.
fn delete_entry_with_notes(
    history_conn: &rusqlite::Connection,
    notes_conn: &rusqlite::Connection,
    id: &str,
) -> rusqlite::Result<()> {
    let tx = history_conn.unchecked_transaction()?;
    let path = history_db::get_entry_path(&tx, id)?;
    history_db::delete_history_entry(&tx, id)?;
    if let Some(path) = path {
        notes_db::delete_project_notes_for_path(notes_conn, &path)?;
    }
    tx.commit()
}

#[tauri::command(async)]
pub fn update_history_entry(
    state: tauri::State<'_, HistoryDbState>,
    id: String,
    name: String,
    path: String,
) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    history_db::update_history_entry(&conn, &id, &name, &path).map_err(|e| match &e {
        rusqlite::Error::QueryReturnedNoRows => i18n::t("backend.history.not_found"),
        rusqlite::Error::SqliteFailure(err, _)
            if err.code == rusqlite::ffi::ErrorCode::ConstraintViolation =>
        {
            i18n::t("backend.history.path_exists")
        }
        _ => e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use tauri::Manager;

    /// Mock Tauri app with in-memory notes/history databases.
    fn mock_app() -> tauri::App<tauri::test::MockRuntime> {
        let notes = notes_db::init_db(":memory:").unwrap();
        let history = history_db::init_db(":memory:").unwrap();

        tauri::test::mock_builder()
            .manage(NotesDbState(Mutex::new(notes)))
            .manage(HistoryDbState(Mutex::new(history)))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap()
    }

    #[cfg(unix)]
    fn symlinked_project(dir: &tempfile::TempDir) -> String {
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        format!("{}/", link.display())
    }

    #[test]
    fn a_failed_notes_purge_keeps_the_history_entry() {
        let app = mock_app();
        add_history_entry(
            app.state::<HistoryDbState>(),
            "Project".into(),
            "/tmp/some-project".into(),
        )
        .unwrap();
        let entries = get_history(app.state::<HistoryDbState>()).unwrap();
        let id = entries[0].id.clone();

        // A notes database without its table makes the purge fail.
        let broken_notes = rusqlite::Connection::open_in_memory().unwrap();
        let history = app.state::<HistoryDbState>();
        let history_conn = history.0.lock().unwrap();
        assert!(delete_entry_with_notes(&history_conn, &broken_notes, &id).is_err());
        drop(history_conn);

        assert_eq!(get_history(app.state::<HistoryDbState>()).unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn deleting_a_history_entry_purges_every_historical_note_id() {
        let app = mock_app();
        let dir = tempfile::tempdir().unwrap();
        let path = symlinked_project(&dir);

        add_history_entry(
            app.state::<HistoryDbState>(),
            "Project".into(),
            path.clone(),
        )
        .unwrap();

        // Notes written by every version: normalized, legacy raw-string and
        // canonical-path ids all coexist in the database.
        let ids = notes_db::project_ids_for_path(&path);
        assert_eq!(ids.len(), 3, "expected all historical ids, got {ids:?}");
        for id in &ids {
            add_note(
                app.state::<NotesDbState>(),
                "Project note".into(),
                "c".into(),
                "project".into(),
                Some(id.clone()),
            )
            .unwrap();
        }
        add_note(
            app.state::<NotesDbState>(),
            "Global".into(),
            "g".into(),
            "global".into(),
            None,
        )
        .unwrap();

        let entry_id = get_history(app.state::<HistoryDbState>()).unwrap()[0]
            .id
            .clone();
        delete_history_entry(
            app.state::<HistoryDbState>(),
            app.state::<NotesDbState>(),
            entry_id,
        )
        .unwrap();

        let left = get_all_notes(app.state::<NotesDbState>()).unwrap();
        assert_eq!(left.len(), 1, "only the global note may survive: {left:?}");
        assert_eq!(left[0].title, "Global");
    }

    #[cfg(unix)]
    #[test]
    fn deleting_a_history_entry_whose_folder_is_gone_still_purges_its_notes() {
        // The id was computed while the folder existed; deleting the folder
        // must not change it, otherwise the notes are orphaned forever.
        let app = mock_app();
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let project = link.join("project");
        std::fs::create_dir(&project).unwrap();
        let path = project.to_str().unwrap().to_string();

        add_history_entry(
            app.state::<HistoryDbState>(),
            "Project".into(),
            path.clone(),
        )
        .unwrap();
        let project_id = get_current_project_id(path.clone());
        add_note(
            app.state::<NotesDbState>(),
            "Project note".into(),
            "c".into(),
            "project".into(),
            Some(project_id),
        )
        .unwrap();

        // The folder (and the symlink target) disappear before the removal.
        std::fs::remove_dir_all(&real).unwrap();
        assert!(!project.exists());

        let entry_id = get_history(app.state::<HistoryDbState>()).unwrap()[0]
            .id
            .clone();
        delete_history_entry(
            app.state::<HistoryDbState>(),
            app.state::<NotesDbState>(),
            entry_id,
        )
        .unwrap();

        assert!(
            get_all_notes(app.state::<NotesDbState>())
                .unwrap()
                .is_empty()
        );
    }
}
