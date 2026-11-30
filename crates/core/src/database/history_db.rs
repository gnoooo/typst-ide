use rusqlite::{Connection, Error, OptionalExtension, Result};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

pub fn init_db(path: &str) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS history (
            id TEXT PRIMARY KEY NOT NULL,
            name TEXT NOT NULL,
            path TEXT NOT NULL UNIQUE,
            granted INTEGER NOT NULL DEFAULT 0,
            created_at DEFAULT CURRENT_TIMESTAMP,
            updated_at DEFAULT CURRENT_TIMESTAMP
        )",
        [],
    )?;
    migrate_granted_column(&conn)?;
    grant_legacy_entries_once(&conn)?;
    Ok(conn)
}

/// `PRAGMA user_version` once [`grant_legacy_entries_once`] has run.
const LEGACY_GRANT_VERSION: i64 = 1;

/// Grants, once per database, the entries recorded before the `granted`
/// column existed, within the limits those versions already enforced.
///
/// Older versions accepted any project folder inside the user's home
/// directory (outside Flatpak), and only added a history entry after the
/// project was opened or created. Leaving all of them at `granted = 0` made
/// every recent project, and the project reopened at startup, refused after
/// the upgrade. Only entries strictly inside the home directory are granted,
/// so nothing becomes reachable that the previous version did not already
/// allow; the others keep the "pick it again" flow. Entries added afterwards
/// (config import, typed paths) keep the strict rule: the marker stops this
/// from running again.
fn grant_legacy_entries_once(conn: &Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version >= LEGACY_GRANT_VERSION {
        return Ok(());
    }
    if let Some(home) = home_dir() {
        let paths: Vec<String> = {
            let mut stmt = conn.prepare("SELECT path FROM history WHERE granted = 0")?;
            stmt.query_map([], |row| row.get(0))?
                .collect::<Result<Vec<_>>>()?
        };
        for path in paths {
            if is_strictly_inside(Path::new(&path), &home) {
                conn.execute("UPDATE history SET granted = 1 WHERE path = ?1", [&path])?;
            }
        }
    }
    conn.pragma_update(None, "user_version", LEGACY_GRANT_VERSION)?;
    Ok(())
}

/// The user's home directory, canonicalized when possible.
fn home_dir() -> Option<PathBuf> {
    #[allow(deprecated)] // fixed on every platform since Rust 1.86
    let home = std::env::home_dir()?;
    Some(std::fs::canonicalize(&home).unwrap_or(home))
}

/// Whether `path` lies inside `home` (and is not `home` itself). A missing
/// path is compared as written, like the previous versions did, but never
/// when it contains `..`.
fn is_strictly_inside(path: &Path, home: &Path) -> bool {
    let resolved = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(_) => {
            if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
                return false;
            }
            path.to_path_buf()
        }
    };
    resolved != home && resolved.starts_with(home)
}

/// Adds the `granted` column to databases created before it existed.
///
/// The column records whether the path was ever validated by a native folder
/// picker (directly, or by being created through `create_project`). Only those
/// paths may be re-granted at startup: a path merely typed into the history UI
/// must not survive a restart as an allowed project root, otherwise a
/// compromised webview could persist an arbitrary path and escape the FS
/// sandbox on the next launch.
fn migrate_granted_column(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(history)")?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>>>()?;
    if !columns.iter().any(|column| column == "granted") {
        conn.execute(
            "ALTER TABLE history ADD COLUMN granted INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

#[derive(Serialize, Debug)]
pub struct HistoryEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    /// Whether this path was validated by a native folder picker. Only these
    /// entries are re-granted to the FS sandbox on startup.
    pub granted: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// A history entry as stored in an export file (timestamps are regenerated
/// on import; the `id` is kept so re-importing never duplicates anything).
#[derive(Deserialize, Debug)]
pub struct HistoryImport {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// Adds or refreshes a history entry.
///
/// `granted` must only be true when the path came from a native folder picker
/// (or was created by `create_project`). An existing grant is never downgraded:
/// re-adding a typed path for an already-granted project keeps it granted.
pub fn add_entry(conn: &Connection, name: &str, path: &str, granted: bool) -> Result<bool> {
    // Le booléen garde la sémantique « nouvelle entrée » attendue par le frontend
    let already = conn
        .query_row("SELECT 1 FROM history WHERE path = ?1", [path], |_| Ok(()))
        .optional()?
        .is_some();

    let id = Uuid::new_v4().to_string();

    // Rouvrir un projet doit remonter la ligne en tête
    // (get_history trie par updated_at), le ignore était un no-op
    conn.execute(
        "INSERT INTO history (id, name, path, granted) VALUES (?, ?, ?, ?)
         ON CONFLICT(path) DO UPDATE SET
             updated_at = CURRENT_TIMESTAMP,
             granted = MAX(history.granted, excluded.granted)",
        rusqlite::params![id, name, path, granted],
    )?;

    Ok(!already)
}

/// Paths of the history entries that were validated by a native folder picker.
/// Only these may be re-granted to the FS sandbox at startup.
pub fn get_granted_paths(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT path FROM history WHERE granted = 1")?;
    let paths = stmt.query_map([], |row| row.get::<_, String>(0))?;
    paths.collect::<Result<Vec<_>>>()
}

pub fn get_history(conn: &Connection) -> Result<Vec<HistoryEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, path, granted, created_at, updated_at FROM history ORDER BY updated_at DESC",
    )?;
    let history_iter = stmt.query_map([], |row| {
        Ok(HistoryEntry {
            id: row.get(0)?,
            name: row.get(1)?,
            path: row.get(2)?,
            granted: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
        })
    })?;
    let history = history_iter.collect::<Result<Vec<_>, _>>()?;
    Ok(history)
}

pub fn delete_history_entry(conn: &Connection, id: &str) -> Result<()> {
    conn.execute("DELETE FROM history WHERE id = ?", [id])?;
    Ok(())
}

/// Path of a history entry, to purge project-scoped data alongside it.
pub fn get_entry_path(conn: &Connection, id: &str) -> Result<Option<String>> {
    conn.query_row("SELECT path FROM history WHERE id = ?", [id], |row| {
        row.get(0)
    })
    .optional()
}

pub fn update_history_entry(conn: &Connection, id: &str, name: &str, path: &str) -> Result<()> {
    // Editing the path is a typed value, not a picker grant: drop the grant
    // when the path changes. Re-opening the relocated folder goes through the
    // picker and `open_project`, which restores the grant.
    let updated = conn.execute(
        "
        UPDATE history SET
            name = ?,
            granted = CASE WHEN path = ? THEN granted ELSE 0 END,
            path = ?,
            updated_at = CURRENT_TIMESTAMP
        WHERE id = ?
    ",
        rusqlite::params![name, path, path, id],
    )?;
    // Renommer une entrée supprimée ailleurs dans une vue obsolète
    // ne doit pas se terminer en faux succès sans message
    if updated == 0 {
        return Err(Error::QueryReturnedNoRows);
    }
    Ok(())
}

/// Inserts exported history entries, skipping any whose id or path already
/// exists. Returns the number of entries actually inserted.
pub fn import_history(conn: &Connection, entries: &[HistoryImport]) -> Result<usize> {
    // Une transaction pour que l'échec d'une ligne annule tout l'import.
    let tx = conn.unchecked_transaction()?;
    // Imported paths come from another machine and were never picked here:
    // they are inserted ungranted and require a picker before being opened.
    let mut stmt = tx.prepare(
        "INSERT OR IGNORE INTO history (id, name, path, granted) VALUES (?1, ?2, ?3, 0)",
    )?;
    let mut inserted = 0;
    for entry in entries {
        inserted += stmt.execute((&entry.id, &entry.name, &entry.path))?;
    }
    drop(stmt);
    tx.commit()?;
    Ok(inserted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::thread::sleep;
    use std::time::Duration;

    #[test]
    fn upgrade_grants_legacy_entries_inside_home_once() {
        let home = home_dir().expect("a home directory");
        let inside = home.join(".typst-ide-test-missing").join("old");
        let inside = inside.to_str().unwrap().to_string();
        let home_str = home.to_str().unwrap().to_string();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let path = path.to_str().unwrap();
        {
            // Layout of the versions before the `granted` column.
            let conn = Connection::open(path).unwrap();
            conn.execute_batch(
                "CREATE TABLE history (
                    id TEXT PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    path TEXT NOT NULL UNIQUE,
                    created_at DEFAULT CURRENT_TIMESTAMP,
                    updated_at DEFAULT CURRENT_TIMESTAMP
                );",
            )
            .unwrap();
            for (id, p) in [
                ("1", inside.as_str()),
                ("2", home_str.as_str()),
                ("3", "/opt/outside"),
            ] {
                conn.execute(
                    "INSERT INTO history (id, name, path) VALUES (?1, 'p', ?2)",
                    [id, p],
                )
                .unwrap();
            }
            let escape = format!("{home_str}/../escape");
            conn.execute(
                "INSERT INTO history (id, name, path) VALUES ('4', 'p', ?1)",
                [&escape],
            )
            .unwrap();
        }

        let conn = init_db(path).unwrap();
        assert_eq!(
            get_granted_paths(&conn).unwrap(),
            vec![inside.clone()],
            "only legacy entries strictly inside home are granted"
        );

        // Entries added after the upgrade keep the strict rule across restarts.
        add_entry(&conn, "typed", &format!("{home_str}/typed"), false).unwrap();
        drop(conn);
        let conn = init_db(path).unwrap();
        assert_eq!(get_granted_paths(&conn).unwrap(), vec![inside]);
    }

    fn fresh_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE history (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                path TEXT NOT NULL UNIQUE,
                granted INTEGER NOT NULL DEFAULT 0,
                created_at DEFAULT CURRENT_TIMESTAMP,
                updated_at DEFAULT CURRENT_TIMESTAMP
            )",
        )
        .unwrap();
        conn
    }

    #[test]
    fn reopening_moves_the_project_to_the_top() {
        let conn = fresh_db();
        add_entry(&conn, "A", "/tmp/a", true).unwrap();
        sleep(Duration::from_millis(1100));
        add_entry(&conn, "B", "/tmp/b", true).unwrap();
        assert_eq!(get_history(&conn).unwrap()[0].path, "/tmp/b");

        // Le INSERT OR IGNORE d'avant faisait de la réouverture un no-op
        sleep(Duration::from_millis(1100));
        assert!(!add_entry(&conn, "A", "/tmp/a", true).unwrap());
        assert_eq!(get_history(&conn).unwrap()[0].path, "/tmp/a");
    }

    #[test]
    fn update_of_a_deleted_entry_fails() {
        let conn = fresh_db();
        assert!(update_history_entry(&conn, "missing", "n", "/tmp/n").is_err());
    }

    #[test]
    fn update_renaming_onto_an_existing_path_fails() {
        let conn = fresh_db();
        add_entry(&conn, "A", "/tmp/a", false).unwrap();
        add_entry(&conn, "B", "/tmp/b", false).unwrap();

        let id_b = get_history(&conn)
            .unwrap()
            .iter()
            .find(|e| e.path == "/tmp/b")
            .unwrap()
            .id
            .clone();
        assert!(update_history_entry(&conn, &id_b, "B", "/tmp/a").is_err());
        // B garde son chemin d'origine
        assert!(
            get_history(&conn)
                .unwrap()
                .iter()
                .any(|e| e.path == "/tmp/b")
        );
    }

    #[test]
    fn import_history_merges_without_duplicates() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE history (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                path TEXT NOT NULL UNIQUE,
                granted INTEGER NOT NULL DEFAULT 0,
                created_at DEFAULT CURRENT_TIMESTAMP,
                updated_at DEFAULT CURRENT_TIMESTAMP
            )",
            [],
        )
        .unwrap();

        let entries = vec![
            HistoryImport {
                id: "h1".into(),
                name: "Projet A".into(),
                path: "/tmp/a".into(),
            },
            HistoryImport {
                id: "h2".into(),
                name: "Projet B".into(),
                path: "/tmp/b".into(),
            },
        ];
        assert_eq!(import_history(&conn, &entries).unwrap(), 2);
        // Same ids AND/or same paths are skipped on re-import.
        assert_eq!(import_history(&conn, &entries).unwrap(), 0);
        let extra = vec![HistoryImport {
            id: "h3".into(),
            name: "Projet C".into(),
            path: "/tmp/c".into(),
        }];
        assert_eq!(import_history(&conn, &extra).unwrap(), 1);
        assert_eq!(get_history(&conn).unwrap().len(), 3);
    }

    #[test]
    fn import_history_is_atomic_on_failure() {
        let conn = Connection::open_in_memory().unwrap();
        // UNIQUE/NOT NULL/CHECK sont absorbés par INSERT OR IGNORE, la clé
        // étrangère est la seule violation immédiate qui échoue l'INSERT.
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE parents (id TEXT PRIMARY KEY);
             CREATE TABLE history (
                 id TEXT PRIMARY KEY NOT NULL,
                 name TEXT NOT NULL,
                 path TEXT NOT NULL UNIQUE REFERENCES parents(id),
                 granted INTEGER NOT NULL DEFAULT 0,
                 created_at DEFAULT CURRENT_TIMESTAMP,
                 updated_at DEFAULT CURRENT_TIMESTAMP
             )",
        )
        .unwrap();

        let entries = vec![
            HistoryImport {
                id: "h1".into(),
                name: "Projet A".into(),
                path: "/tmp/a".into(),
            },
            HistoryImport {
                id: "h2".into(),
                name: "Projet B".into(),
                path: "missing".into(),
            },
        ];
        assert!(import_history(&conn, &entries).is_err());
        // La ligne valide insérée en premier ne doit pas avoir persisté.
        assert!(get_history(&conn).unwrap().is_empty());
    }

    #[test]
    fn granted_flag_survives_a_downgrade_attempt_and_drives_startup_grants() {
        let conn = fresh_db();
        // A picked path is granted; adding it again as a typed entry must not
        // revoke the grant (MAX(history.granted, excluded.granted)).
        add_entry(&conn, "Picked", "/tmp/picked", true).unwrap();
        add_entry(&conn, "Picked", "/tmp/picked", false).unwrap();
        assert_eq!(get_granted_paths(&conn).unwrap(), vec!["/tmp/picked"]);

        // A typed path is not granted.
        add_entry(&conn, "Typed", "/tmp/typed", false).unwrap();
        assert_eq!(get_granted_paths(&conn).unwrap(), vec!["/tmp/picked"]);
    }

    #[test]
    fn editing_a_path_revokes_its_grant() {
        let conn = fresh_db();
        add_entry(&conn, "Picked", "/tmp/picked", true).unwrap();
        let id = get_history(&conn).unwrap()[0].id.clone();

        // Renaming only keeps the grant.
        update_history_entry(&conn, &id, "Renamed", "/tmp/picked").unwrap();
        assert_eq!(get_granted_paths(&conn).unwrap(), vec!["/tmp/picked"]);

        // Changing the path is a typed value: the grant is dropped.
        update_history_entry(&conn, &id, "Moved", "/tmp/elsewhere").unwrap();
        assert!(get_granted_paths(&conn).unwrap().is_empty());
    }

    #[test]
    fn init_db_adds_the_granted_column_to_legacy_databases() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        {
            // Schema created by the previous version (no `granted` column).
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "CREATE TABLE history (
                    id TEXT PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    path TEXT NOT NULL UNIQUE,
                    created_at DEFAULT CURRENT_TIMESTAMP,
                    updated_at DEFAULT CURRENT_TIMESTAMP
                )",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO history (id, name, path) VALUES ('old', 'Old', '/tmp/old')",
                [],
            )
            .unwrap();
        }

        let conn = init_db(&path.to_string_lossy()).unwrap();
        let history = get_history(&conn).unwrap();
        assert_eq!(history.len(), 1);
        // A legacy row outside the home directory is NOT granted: the previous
        // version did not allow it either, so the user picks it again once
        // (the history relocate flow).
        assert!(!history[0].granted);
        assert!(get_granted_paths(&conn).unwrap().is_empty());
    }
}
