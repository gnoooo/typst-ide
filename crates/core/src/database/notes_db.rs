use std::path::{Component, Path, PathBuf};

use chrono::Utc;
use rusqlite::{Connection, Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// `PRAGMA user_version` value recording that the project-id migration ran.
/// Bump it only if the migration has to run again on existing databases.
const PROJECT_ID_MIGRATION_VERSION: i64 = 1;

/// Lowercase hex SHA-256 of a byte string (the id format stored in `notes`).
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Id used by versions before the path normalization: the raw path string,
/// byte for byte. Only kept to find (and re-link) the notes written by those
/// versions.
fn legacy_project_id(path: &str) -> String {
    sha256_hex(path.as_bytes())
}

/// Id used by the first (canonicalizing) version of the normalization: the
/// hash of the path after `std::fs::canonicalize`. It can only be recomputed
/// while the path still exists, and it is no longer produced.
fn canonical_project_id(path: &str) -> Option<String> {
    std::fs::canonicalize(path)
        .ok()
        .map(|canonical| sha256_hex(canonical.as_os_str().as_encoded_bytes()))
}

/// Normalizes a project path textually: drops `.` segments, duplicate
/// separators and a trailing separator, and resolves `..` by removing the
/// preceding segment.
///
/// The normalization deliberately never touches the file system. Canonicalizing
/// resolved symlinks, so a path whose folder was temporarily missing (unmounted
/// drive, symlinked parent such as `/home` → `/var/home`) fell back to a
/// different spelling and got a different id: the notes looked lost while the
/// folder was absent. A textual id is stable whether or not the folder exists.
fn normalize_project_path(path: &str) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let last = normalized.components().next_back();
                match last {
                    // `/a/b/..` → `/a`
                    Some(Component::Normal(_)) => {
                        normalized.pop();
                    }
                    // `/..` cannot go above the root: keep `/` (same for `C:\`).
                    Some(Component::RootDir | Component::Prefix(_)) => {}
                    // Relative path with no segment left to remove: keep `..`.
                    _ => normalized.push(".."),
                }
            }
            other => normalized.push(other),
        }
    }
    normalized
}

/// Hash of the project path, used as the project id of notes and history.
///
/// The path is normalized textually first (see `normalize_project_path`) so
/// the same folder keeps the same id whatever separator spelling the frontend
/// sent, and whether or not the folder currently exists. The result stays a
/// 64-character hex SHA-256.
pub fn project_id_from_path(path: &str) -> String {
    sha256_hex(normalize_project_path(path).as_os_str().as_encoded_bytes())
}

/// Every id the project-scoped notes of `path` may be stored under: the
/// current normalized id, the legacy raw-string hash (pre-normalization
/// versions) and the canonical-path hash (the canonicalizing version), when it
/// can still be recomputed. Deduplicated.
pub fn project_ids_for_path(path: &str) -> Vec<String> {
    let mut ids = vec![project_id_from_path(path)];
    let legacy = legacy_project_id(path);
    if !ids.contains(&legacy) {
        ids.push(legacy);
    }
    if let Some(canonical) = canonical_project_id(path)
        && !ids.contains(&canonical)
    {
        ids.push(canonical);
    }
    ids
}

/// One-time, idempotent migration of the project-scoped notes written before
/// [`project_id_from_path`] normalized paths.
///
/// `paths` are the project paths known to the app (the history entries). For
/// each of them the legacy raw-string hash and, when it still exists, the
/// canonical hash are recomputed; the notes stored under them are re-linked to
/// the normalized id. Returns the number of note rows updated.
///
/// Running it again is a no-op: neither stale id matches a row any more.
pub fn migrate_project_ids(conn: &Connection, paths: &[String]) -> Result<usize> {
    // One transaction so a failure re-links nothing rather than half the notes.
    let tx = conn.unchecked_transaction()?;
    let mut stmt = tx.prepare("UPDATE notes SET project_id = ?1 WHERE project_id = ?2")?;
    let mut updated = 0;
    for path in paths {
        let normalized = project_id_from_path(path);
        for stale in project_ids_for_path(path) {
            if stale != normalized {
                updated += stmt.execute((&normalized, &stale))?;
            }
        }
    }
    drop(stmt);
    tx.commit()?;
    Ok(updated)
}

/// Returns whether [`migrate_project_ids`] already ran on this database.
fn project_id_migration_done(conn: &Connection) -> Result<bool> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(version >= PROJECT_ID_MIGRATION_VERSION)
}

/// Runs [`migrate_project_ids`] at most once for a notes database.
///
/// The migration is only correct on the first launch after the upgrade: it maps
/// the raw path strings known at that moment to the normalized id. Once the
/// history changed (a project moved, its old folder was replaced by a symlink
/// or reused by another project), running it again could attach a project's
/// notes to the wrong project. Completion is therefore recorded in
/// `PRAGMA user_version`; the caller may invoke this on every launch.
///
/// Returns 0 when it had already run. A failure leaves the marker untouched so
/// the next launch retries.
pub fn migrate_project_ids_once(conn: &Connection, paths: &[String]) -> Result<usize> {
    if project_id_migration_done(conn)? {
        return Ok(0);
    }
    let updated = migrate_project_ids(conn, paths)?;
    conn.pragma_update(None, "user_version", PROJECT_ID_MIGRATION_VERSION)?;
    Ok(updated)
}

pub fn init_db(path: &str) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS notes (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            content TEXT NOT NULL,
            scope TEXT NOT NULL,
            project_id TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )",
        [],
    )?;
    Ok(conn)
}

#[derive(Serialize, Debug)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub content: String,
    pub scope: String,
    pub project_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// A note as stored in an export file (timestamps are regenerated on import).
#[derive(Deserialize, Debug)]
pub struct NoteImport {
    pub id: String,
    pub title: String,
    pub content: String,
    pub scope: String,
    pub project_id: Option<String>,
}

pub fn add_note(
    conn: &Connection,
    title: &str,
    content: &str,
    scope: &str,
    project_id: Option<&str>,
) -> Result<()> {
    let id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();

    conn.execute(
        "INSERT INTO notes (id, title, content, scope, project_id, created_at, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (&id, &title, &content, &scope, &project_id, &now, &now),
    )?;
    Ok(())
}

pub fn get_all_notes(conn: &Connection) -> Result<Vec<Note>, Error> {
    let mut stmt = conn.prepare(
        "SELECT id, title, content, scope, project_id, created_at, updated_at FROM notes",
    )?;

    let notes = stmt.query_map([], |row| {
        Ok(Note {
            id: row.get(0)?,
            title: row.get(1)?,
            content: row.get(2)?,
            scope: row.get(3)?,
            project_id: row.get(4)?,
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
        })
    })?;
    notes.collect::<Result<Vec<_>>>()
}

pub fn get_global_notes(conn: &Connection) -> Result<Vec<Note>, Error> {
    let mut stmt = conn.prepare(
        "SELECT id, title, content, scope, project_id, created_at, updated_at FROM notes WHERE scope = 'global'"
    )?;

    let notes = stmt.query_map([], |row| {
        Ok(Note {
            id: row.get(0)?,
            title: row.get(1)?,
            content: row.get(2)?,
            scope: "global".to_string(),
            project_id: None,
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
        })
    })?;
    notes.collect::<Result<Vec<_>>>()
}

pub fn get_project_notes(conn: &Connection, project_id: &str) -> Result<Vec<Note>, Error> {
    let mut stmt = conn.prepare(
        "SELECT id, title, content, scope, project_id, created_at, updated_at FROM notes WHERE scope = 'project' AND project_id = ?1"
    )?;

    let notes = stmt.query_map([project_id], |row| {
        Ok(Note {
            id: row.get(0)?,
            title: row.get(1)?,
            content: row.get(2)?,
            scope: "project".to_string(),
            project_id: Some(project_id.to_string()),
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
        })
    })?;
    notes.collect::<Result<Vec<_>>>()
}

pub fn delete_note(conn: &Connection, note_id: &str) -> Result<()> {
    let mut stmt = conn.prepare("DELETE FROM notes WHERE id = ?1")?;
    stmt.execute([note_id])?;
    Ok(())
}

/// Deletes every project-scoped note of one project (by its hashed path).
/// Called when the project is removed from the app, so content of a
/// deleted project no longer stays in exports.
pub fn delete_project_notes(conn: &Connection, project_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM notes WHERE scope = 'project' AND project_id = ?1",
        [project_id],
    )?;
    Ok(())
}

/// Deletes every project-scoped note of the project at `path`, whichever id
/// older versions stored it under (legacy raw-string hash, canonical hash) as
/// well as the current normalized id. Returns the number of deleted rows.
///
/// Deleting by path instead of by a single computed id matters when the folder
/// is already gone: the notes must not be orphaned in the database forever.
pub fn delete_project_notes_for_path(conn: &Connection, path: &str) -> Result<usize> {
    let mut deleted = 0;
    for project_id in project_ids_for_path(path) {
        deleted += conn.execute(
            "DELETE FROM notes WHERE scope = 'project' AND project_id = ?1",
            [project_id],
        )?;
    }
    Ok(deleted)
}

pub fn update_note(
    conn: &Connection,
    note_id: &str,
    title: &str,
    content: &str,
    scope: &str,
    project_id: Option<&str>,
) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    let mut stmt = conn.prepare(
        "UPDATE notes SET title = ?1, content = ?2, scope = ?3, project_id = ?4, updated_at = ?5 WHERE id = ?6"
    )?;
    let updated = stmt.execute((&title, &content, &scope, &project_id, &now, &note_id))?;
    // Modifier une note supprimée ailleurs dans une vue obsolète
    // ne doit pas se terminer en faux succès sans message
    if updated == 0 {
        return Err(Error::QueryReturnedNoRows);
    }
    Ok(())
}

/// Inserts exported notes, skipping any whose id already exists.
/// Returns the number of notes actually inserted.
pub fn import_notes(conn: &Connection, notes: &[NoteImport]) -> Result<usize> {
    // Une transaction pour que l'échec d'une ligne annule tout l'import.
    let tx = conn.unchecked_transaction()?;
    let now = Utc::now().to_rfc3339();
    let mut stmt = tx.prepare(
        "INSERT OR IGNORE INTO notes (id, title, content, scope, project_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    let mut inserted = 0;
    for note in notes {
        inserted += stmt.execute((
            &note.id,
            &note.title,
            &note.content,
            &note.scope,
            &note.project_id,
            &now,
            &now,
        ))?;
    }
    drop(stmt);
    tx.commit()?;
    Ok(inserted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn fresh_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE notes (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                content TEXT NOT NULL,
                scope TEXT NOT NULL,
                project_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )",
        )
        .unwrap();
        conn
    }

    #[test]
    fn project_ids_keep_their_stored_format() {
        // Known SHA-256 of "abc": another format would orphan existing notes.
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn update_of_a_deleted_note_fails() {
        let conn = fresh_db();
        assert!(update_note(&conn, "missing", "t", "c", "global", None).is_err());
    }

    #[test]
    fn update_of_a_live_note_succeeds() {
        let conn = fresh_db();
        add_note(&conn, "One", "content", "global", None).unwrap();
        let id = get_all_notes(&conn).unwrap()[0].id.clone();
        update_note(&conn, &id, "Two", "edited", "global", None).unwrap();
        let note = &get_all_notes(&conn).unwrap()[0];
        assert_eq!(note.title, "Two");
        assert_eq!(note.content, "edited");
    }

    #[test]
    fn import_notes_merges_without_duplicates() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE notes (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                content TEXT NOT NULL,
                scope TEXT NOT NULL,
                project_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )",
            [],
        )
        .unwrap();

        let notes = vec![
            NoteImport {
                id: "a".into(),
                title: "One".into(),
                content: "content".into(),
                scope: "global".into(),
                project_id: None,
            },
            NoteImport {
                id: "b".into(),
                title: "Two".into(),
                content: "more".into(),
                scope: "project".into(),
                project_id: Some("p1".into()),
            },
        ];
        assert_eq!(import_notes(&conn, &notes).unwrap(), 2);
        // Re-importing the same ids inserts nothing.
        assert_eq!(import_notes(&conn, &notes).unwrap(), 0);
        // A mix of new and existing ids only inserts the new ones.
        let mixed = vec![
            NoteImport {
                id: "a".into(),
                title: "One".into(),
                content: "changed".into(),
                scope: "global".into(),
                project_id: None,
            },
            NoteImport {
                id: "c".into(),
                title: "Three".into(),
                content: "new".into(),
                scope: "global".into(),
                project_id: None,
            },
        ];
        assert_eq!(import_notes(&conn, &mixed).unwrap(), 1);
        let all = get_all_notes(&conn).unwrap();
        assert_eq!(all.len(), 3);
        assert!(all.iter().any(|n| n.id == "c"));
    }

    #[test]
    fn import_notes_is_atomic_on_failure() {
        let conn = Connection::open_in_memory().unwrap();
        // UNIQUE/NOT NULL/CHECK sont absorbés par INSERT OR IGNORE, la clé
        // étrangère est la seule violation immédiate qui échoue l'INSERT.
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE parents (id TEXT PRIMARY KEY);
             CREATE TABLE notes (
                 id TEXT PRIMARY KEY,
                 title TEXT NOT NULL,
                 content TEXT NOT NULL,
                 scope TEXT NOT NULL,
                 project_id TEXT REFERENCES parents(id),
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             )",
        )
        .unwrap();

        let notes = vec![
            NoteImport {
                id: "a".into(),
                title: "One".into(),
                content: "content".into(),
                scope: "global".into(),
                project_id: None,
            },
            NoteImport {
                id: "b".into(),
                title: "Two".into(),
                content: "content".into(),
                scope: "project".into(),
                project_id: Some("missing".into()),
            },
        ];
        assert!(import_notes(&conn, &notes).is_err());
        // La ligne valide insérée en premier ne doit pas avoir persisté.
        assert!(get_all_notes(&conn).unwrap().is_empty());
    }

    // ###########################################################
    // Path normalization

    /// A path inside a temp dir that does not exist, so the lexical branch of
    /// the normalization is exercised deterministically.
    fn missing_path(dir: &tempfile::TempDir, child: &str) -> String {
        let path = dir.path().join(child);
        assert!(!path.exists());
        path.to_str().unwrap().to_string()
    }

    #[test]
    fn trailing_slash_hashes_like_no_slash() {
        let dir = tempfile::tempdir().unwrap();
        let base = missing_path(&dir, "no-such-project");

        let plain = project_id_from_path(&base);
        assert_eq!(project_id_from_path(&format!("{base}/")), plain);
        assert_eq!(plain.len(), 64);
        assert!(plain.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn dot_segments_are_normalized() {
        let dir = tempfile::tempdir().unwrap();
        let plain = missing_path(&dir, "no-such/a/b");
        let dotted = format!("{}/./b", dir.path().join("no-such/a").display());

        assert_eq!(project_id_from_path(&dotted), project_id_from_path(&plain));
    }

    #[test]
    fn duplicate_separators_are_normalized() {
        let dir = tempfile::tempdir().unwrap();
        let plain = missing_path(&dir, "no-such/a/b");
        let noisy = format!("{}///b", dir.path().join("no-such/a").display());

        assert_eq!(project_id_from_path(&noisy), project_id_from_path(&plain));
    }

    #[test]
    fn parent_segments_are_resolved_lexically() {
        let dir = tempfile::tempdir().unwrap();
        let plain = missing_path(&dir, "no-such/a/c");
        let detour = format!("{}/b/../c", dir.path().join("no-such/a").display());

        assert_eq!(project_id_from_path(&detour), project_id_from_path(&plain));
        // `..` at the root cannot escape it.
        assert_eq!(project_id_from_path("/.."), project_id_from_path("/"));
    }

    #[test]
    fn id_is_stable_when_the_folder_disappears() {
        // Regression: canonicalizing an existing folder made the id change as
        // soon as the folder was missing (unmounted drive, deleted project),
        // so the notes vanished until the folder came back.
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let path = project.to_str().unwrap().to_string();

        let while_present = project_id_from_path(&path);
        std::fs::remove_dir_all(&project).unwrap();
        assert_eq!(project_id_from_path(&path), while_present);
    }

    #[cfg(unix)]
    #[test]
    fn id_is_stable_when_a_symlinked_parent_disappears() {
        // Same regression with a symlinked parent (`/home` → `/var/home`): the
        // old canonicalizing id depended on the link target existing.
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let project = link.join("project");
        std::fs::create_dir(&project).unwrap();
        let path = project.to_str().unwrap().to_string();

        let while_present = project_id_from_path(&path);
        std::fs::remove_dir_all(&real).unwrap();
        assert_eq!(project_id_from_path(&path), while_present);
    }

    #[test]
    fn distinct_paths_keep_distinct_ids() {
        let dir = tempfile::tempdir().unwrap();
        assert_ne!(
            project_id_from_path(&missing_path(&dir, "project-a")),
            project_id_from_path(&missing_path(&dir, "project-b"))
        );
    }

    // ###########################################################
    // Project id migration

    /// A path whose legacy (raw string) and normalized hashes differ: the
    /// existing temp dir canonicalizes without the trailing separator.
    fn migratable_path(dir: &tempfile::TempDir) -> String {
        let path = format!("{}/", dir.path().display());
        assert_ne!(legacy_project_id(&path), project_id_from_path(&path));
        path
    }

    #[test]
    fn migration_relinks_a_legacy_note_to_the_normalized_id() {
        let conn = fresh_db();
        let dir = tempfile::tempdir().unwrap();
        let path = migratable_path(&dir);
        let legacy = legacy_project_id(&path);
        let normalized = project_id_from_path(&path);

        add_note(&conn, "Old", "content", "project", Some(&legacy)).unwrap();
        assert_eq!(migrate_project_ids(&conn, &[path]).unwrap(), 1);

        let found = get_project_notes(&conn, &normalized).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "Old");
        assert!(get_project_notes(&conn, &legacy).unwrap().is_empty());
    }

    #[test]
    fn migration_leaves_a_note_already_under_the_normalized_id_alone() {
        let conn = fresh_db();
        let dir = tempfile::tempdir().unwrap();
        let path = migratable_path(&dir);
        let normalized = project_id_from_path(&path);

        add_note(&conn, "Current", "content", "project", Some(&normalized)).unwrap();
        assert_eq!(migrate_project_ids(&conn, &[path]).unwrap(), 0);
        assert_eq!(get_project_notes(&conn, &normalized).unwrap().len(), 1);
    }

    #[test]
    fn migration_is_idempotent() {
        let conn = fresh_db();
        let dir = tempfile::tempdir().unwrap();
        let path = migratable_path(&dir);
        add_note(
            &conn,
            "Old",
            "content",
            "project",
            Some(&legacy_project_id(&path)),
        )
        .unwrap();

        assert_eq!(
            migrate_project_ids(&conn, std::slice::from_ref(&path)).unwrap(),
            1
        );
        // Second run: nothing is stored under the legacy id any more.
        assert_eq!(
            migrate_project_ids(&conn, std::slice::from_ref(&path)).unwrap(),
            0
        );
        assert_eq!(get_all_notes(&conn).unwrap().len(), 1);
    }

    #[test]
    fn migration_does_not_touch_other_projects_or_global_notes() {
        let conn = fresh_db();
        let migrated_dir = tempfile::tempdir().unwrap();
        let other_dir = tempfile::tempdir().unwrap();
        let migrated_path = migratable_path(&migrated_dir);
        let other_path = migratable_path(&other_dir);
        let other_legacy = legacy_project_id(&other_path);

        add_note(
            &conn,
            "Migrated",
            "c",
            "project",
            Some(&legacy_project_id(&migrated_path)),
        )
        .unwrap();
        add_note(&conn, "Other", "c", "project", Some(&other_legacy)).unwrap();
        add_note(&conn, "Global", "c", "global", None).unwrap();

        assert_eq!(migrate_project_ids(&conn, &[migrated_path]).unwrap(), 1);

        // The unrelated project keeps its own (still legacy) id...
        assert_eq!(get_project_notes(&conn, &other_legacy).unwrap().len(), 1);
        assert!(
            get_project_notes(&conn, &project_id_from_path(&other_path))
                .unwrap()
                .is_empty()
        );
        // ...and global notes (project_id NULL) are never matched.
        assert_eq!(get_global_notes(&conn).unwrap().len(), 1);
        assert_eq!(get_all_notes(&conn).unwrap().len(), 3);
    }

    #[test]
    fn migration_with_no_known_path_is_a_noop() {
        let conn = fresh_db();
        add_note(
            &conn,
            "Old",
            "c",
            "project",
            Some(&legacy_project_id("/tmp/x/")),
        )
        .unwrap();
        assert_eq!(migrate_project_ids(&conn, &[]).unwrap(), 0);
        assert_eq!(get_all_notes(&conn).unwrap().len(), 1);
    }

    /// A symlinked project path, with a trailing slash: the normalized,
    /// legacy and canonical ids are all different.
    #[cfg(unix)]
    fn symlinked_path(dir: &tempfile::TempDir) -> String {
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        format!("{}/", link.display())
    }

    #[cfg(unix)]
    #[test]
    fn migration_relinks_a_note_saved_under_the_canonical_id() {
        // d02e7f3's canonicalizing version stored the hash of the resolved
        // path. Those notes must follow the migration to the textual id too.
        let conn = fresh_db();
        let dir = tempfile::tempdir().unwrap();
        let path = symlinked_path(&dir);
        let canonical = canonical_project_id(&path).unwrap();
        let normalized = project_id_from_path(&path);
        assert_ne!(canonical, normalized);

        add_note(&conn, "Canonical", "c", "project", Some(canonical.as_str())).unwrap();
        assert_eq!(migrate_project_ids(&conn, &[path]).unwrap(), 1);

        assert_eq!(get_project_notes(&conn, &normalized).unwrap().len(), 1);
        assert!(get_project_notes(&conn, &canonical).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn project_ids_for_path_covers_every_historical_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = symlinked_path(&dir);

        let ids = project_ids_for_path(&path);
        assert_eq!(ids.len(), 3, "normalized, legacy and canonical: {ids:?}");
        assert!(ids.contains(&project_id_from_path(&path)));
        assert!(ids.contains(&sha256_hex(path.as_bytes())));
        let canonical = std::fs::canonicalize(&path).unwrap();
        assert!(ids.contains(&sha256_hex(canonical.as_os_str().as_encoded_bytes())));

        // When the spellings already coincide the ids are deduplicated.
        let plain = dir.path().join("real");
        assert_eq!(
            project_ids_for_path(plain.to_str().unwrap()),
            vec![project_id_from_path(plain.to_str().unwrap())]
        );
    }

    #[cfg(unix)]
    #[test]
    fn deleting_a_project_purges_every_historical_id() {
        let conn = fresh_db();
        let dir = tempfile::tempdir().unwrap();
        let path = symlinked_path(&dir);

        for id in project_ids_for_path(&path) {
            add_note(&conn, "Note", "c", "project", Some(id.as_str())).unwrap();
        }
        add_note(
            &conn,
            "Other",
            "c",
            "project",
            Some(&legacy_project_id("/elsewhere")),
        )
        .unwrap();
        add_note(&conn, "Global", "c", "global", None).unwrap();

        assert_eq!(delete_project_notes_for_path(&conn, &path).unwrap(), 3);
        let left = get_all_notes(&conn).unwrap();
        assert_eq!(left.len(), 2);
        assert!(left.iter().all(|note| note.title != "Note"));
    }

    #[cfg(unix)]
    #[test]
    fn deleting_a_project_whose_folder_is_gone_purges_its_notes() {
        // Regression: the notes were stored under the id computed while the
        // folder existed; once it was deleted the old code recomputed a
        // different id and left the notes orphaned forever.
        let conn = fresh_db();
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let project = link.join("project");
        std::fs::create_dir(&project).unwrap();
        let path = project.to_str().unwrap().to_string();

        let stored_id = project_id_from_path(&path);
        add_note(&conn, "Note", "c", "project", Some(stored_id.as_str())).unwrap();
        std::fs::remove_dir_all(&real).unwrap();

        assert_eq!(delete_project_notes_for_path(&conn, &path).unwrap(), 1);
        assert!(get_all_notes(&conn).unwrap().is_empty());
    }

    #[test]
    fn migration_once_records_completion_and_never_runs_again() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("notes.db");
        let project_dir = tempfile::tempdir().unwrap();
        let path = format!("{}/", project_dir.path().display());
        let legacy = legacy_project_id(&path);
        let normalized = project_id_from_path(&path);

        {
            let conn = init_db(db_path.to_str().unwrap()).unwrap();
            add_note(&conn, "Old", "c", "project", Some(legacy.as_str())).unwrap();
            assert_eq!(
                migrate_project_ids_once(&conn, std::slice::from_ref(&path)).unwrap(),
                1
            );
            assert_eq!(get_project_notes(&conn, &normalized).unwrap().len(), 1);

            // A note that shows up later under a legacy id must not be moved
            // by a second run: the history may have changed in the meantime.
            add_note(&conn, "Later", "c", "project", Some(legacy.as_str())).unwrap();
            assert_eq!(
                migrate_project_ids_once(&conn, std::slice::from_ref(&path)).unwrap(),
                0
            );
            assert_eq!(get_project_notes(&conn, &legacy).unwrap().len(), 1);
        }

        // The marker survives a restart: every launch calls the once variant.
        let conn = init_db(db_path.to_str().unwrap()).unwrap();
        assert_eq!(
            migrate_project_ids_once(&conn, std::slice::from_ref(&path)).unwrap(),
            0
        );
        assert_eq!(get_project_notes(&conn, &legacy).unwrap().len(), 1);
    }

    #[test]
    fn a_failed_migration_does_not_record_completion() {
        let conn = fresh_db();
        conn.execute_batch("DROP TABLE notes").unwrap();

        assert!(migrate_project_ids_once(&conn, &["/tmp/x".to_string()]).is_err());
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 0, "a failed migration must be retried");
    }
}
