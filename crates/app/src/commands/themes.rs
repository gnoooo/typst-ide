// Theme files management.
//
// Themes are plain JSON files stored in `<app config dir>/themes/`.
// The frontend owns the color validation, this layer only enforces the file boundary
// (single `.json` file name, size limit, no symlinks) and the theme document envelope (`format` / `formatVersion`).

use std::path::{Component, Path, PathBuf};

use notify::{RecursiveMode, Watcher, event::EventKind};
use tauri::{Emitter, Manager};

use crate::i18n;

const MAX_THEME_BYTES: u64 = 1024 * 1024;
const FORMAT_ID: &str = "typst-ide-color-scheme";
const FORMAT_VERSION: u64 = 1;
const THEMES_DIR: &str = "themes";
const BUNDLED_THEMES: &[(&str, &str)] = &[
    (
        "catppuccin.json",
        include_str!("../../themes/catppuccin.json"),
    ),
    ("dracula.json", include_str!("../../themes/dracula.json")),
    ("gruvbox.json", include_str!("../../themes/gruvbox.json")),
    ("kanagawa.json", include_str!("../../themes/kanagawa.json")),
    ("nord.json", include_str!("../../themes/nord.json")),
    (
        "solarized.json",
        include_str!("../../themes/solarized.json"),
    ),
    (
        "tokyo-night.json",
        include_str!("../../themes/tokyo-night.json"),
    ),
];
/// FNV-1a hashes of the bundled theme files as earlier builds installed
/// them. An installed file still equal to one of them was never edited, so
/// it is replaced by the current version (edited files are kept). Add the
/// hash of each file whose content changes.
const PREVIOUS_BUNDLED_HASHES: &[u64] = &[
    // first version, with a darker menu bar
    0xfa30ed40f0197414, // catppuccin.json
    0xc844e15c5b673c0e, // dracula.json
    0xef62b1dea2e8639f, // gruvbox.json
    0x7a152f62789db49b, // kanagawa.json
    0xe80dc51b4954716a, // nord.json
    0xd76c705117fda03d, // solarized.json
    0x262ea9b121eb8a92, // tokyo-night.json
];
const README: &str = "\
Typst IDE themes
================

Each *.json file in this folder is a theme.

Format:
{
  \"$schema\": \"https://raw.githubusercontent.com/gnoooo/typst-ide/main/schemas/theme.schema.json\",
  \"format\": \"typst-ide-color-scheme\",
  \"formatVersion\": 1,
  \"name\": \"My theme\",
  \"light\": { \"--bg\": \"#...\", \"--text\": \"#...\" },
  \"dark\":  { \"--bg\": \"#...\", \"--text\": \"#...\" }
}

JSON Schema:
https://raw.githubusercontent.com/gnoooo/typst-ide/main/schemas/theme.schema.json

Add the \"$schema\" key above to get completion and validation in JSON editors.

`light` and `dark` are both optional. A missing variant is disabled in the
theme picker. Only existing color variables are accepted; values are colors
only (no url(...) or arbitrary CSS).
";

#[derive(serde::Serialize)]
pub struct ThemeFile {
    pub file: String,
    pub content: String,
}

/// Returns the themes directory, creating it and a short README if needed.
pub(crate) fn themes_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join(THEMES_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;

    let readme = dir.join("README.txt");
    if !readme.exists() {
        let _ = std::fs::write(&readme, README);
    }
    install_bundled_themes(&dir);
    Ok(dir)
}

/// Copy bundled themes without replacing files edited or supplied by the user.
fn install_bundled_themes(root: &Path) {
    for &(file, payload) in BUNDLED_THEMES {
        install_bundled_theme(root, file, payload, PREVIOUS_BUNDLED_HASHES);
    }
}

/// Writes `payload` as `file` when it is missing, or when it still holds a
/// previous bundled version (its hash is in `previous`).
fn install_bundled_theme(root: &Path, file: &str, payload: &str, previous: &[u64]) {
    let path = root.join(file);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            if !meta.is_file() || meta.len() > MAX_THEME_BYTES {
                return;
            }
            let Ok(installed) = std::fs::read(&path) else {
                return;
            };
            let hash = fnv1a(&installed);
            if hash == fnv1a(payload.as_bytes()) || !previous.contains(&hash) {
                return;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            eprintln!("Themes: cannot inspect {}: {error}", path.display());
            return;
        }
    }
    if let Err(error) = write_theme_at(root, file, payload) {
        eprintln!("Themes: cannot install {}: {error}", path.display());
    }
}

/// 64-bit FNV-1a: stable across builds, unlike the std hasher.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// A theme file name must be one normal path component ending in `.json`.
pub(crate) fn validate_theme_file(name: &str) -> Result<(), String> {
    if name.is_empty() || name == ".json" || name.len() > 200 {
        return Err(i18n::t("backend.themes.invalid_name"));
    }
    if !name.ends_with(".json") {
        return Err(i18n::t("backend.themes.must_be_json"));
    }
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, '/' | '\\'))
    {
        return Err(i18n::t("backend.themes.invalid_name"));
    }
    let path = Path::new(name);
    if path.components().count() != 1
        || !matches!(path.components().next(), Some(Component::Normal(_)))
    {
        return Err(i18n::t("backend.themes.invalid_name"));
    }
    Ok(())
}

fn theme_path(root: &Path, file: &str) -> Result<PathBuf, String> {
    validate_theme_file(file)?;
    Ok(root.join(file))
}

/// Reads a theme file. `Ok(None)` means the file does not exist.
pub(crate) fn read_theme_at(root: &Path, file: &str) -> Result<Option<String>, String> {
    let path = theme_path(root, file)?;
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(i18n::tf(
            "backend.themes.not_a_theme_file",
            &[("path", &path.display().to_string())],
        ));
    }
    if meta.len() > MAX_THEME_BYTES {
        return Err(i18n::tf(
            "backend.themes.too_large",
            &[
                ("path", &path.display().to_string()),
                ("bytes", &meta.len().to_string()),
                ("max", &MAX_THEME_BYTES.to_string()),
            ],
        ));
    }
    std::fs::read_to_string(&path)
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Lists readable `.json` theme files (sorted by file name).
pub(crate) fn list_themes_at(root: &Path) -> Result<Vec<ThemeFile>, String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", root.display())),
    };

    let mut themes = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if validate_theme_file(&name).is_err() {
            continue;
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_THEME_BYTES {
            continue;
        }
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(_) => continue,
        };
        themes.push(ThemeFile {
            file: name,
            content,
        });
    }
    themes.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(themes)
}

/// Writes a theme file atomically, validating the document envelope.
pub(crate) fn write_theme_at(root: &Path, file: &str, payload: &str) -> Result<(), String> {
    let path = theme_path(root, file)?;
    if payload.len() as u64 > MAX_THEME_BYTES {
        return Err(i18n::tf(
            "backend.themes.too_large",
            &[
                ("path", &path.display().to_string()),
                ("bytes", &payload.len().to_string()),
                ("max", &MAX_THEME_BYTES.to_string()),
            ],
        ));
    }

    let doc: serde_json::Value = serde_json::from_str(payload)
        .map_err(|e| i18n::tf("backend.themes.invalid_json", &[("error", &e.to_string())]))?;
    if doc.get("format").and_then(|v| v.as_str()) != Some(FORMAT_ID) {
        return Err(i18n::t("backend.themes.unknown_format"));
    }
    if doc.get("formatVersion").and_then(|v| v.as_u64()) != Some(FORMAT_VERSION) {
        return Err(i18n::t("backend.themes.unsupported_version"));
    }

    std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("theme");
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let tmp = path.with_file_name(format!(".{name}.{}.{nonce}.tmp", std::process::id()));
    std::fs::write(&tmp, payload).map_err(|e| format!("{}: {e}", tmp.display()))?;
    match std::fs::rename(&tmp, &path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(format!("{}: {e}", path.display()))
        }
    }
}

/// Notify the frontend when a theme file changes on disk.
pub fn watch_themes(app: &tauri::AppHandle) -> Result<(), String> {
    let root = themes_root(app)?;
    let handle = app.clone();
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        let Ok(event) = result else { return };
        if !matches!(
            event.kind,
            EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
        ) {
            return;
        }
        for path in event.paths {
            let Some(file) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if validate_theme_file(file).is_err() {
                continue;
            }
            let _ = handle.emit("theme:file-changed", serde_json::json!({ "file": file }));
        }
    })
    .map_err(|error| error.to_string())?;
    watcher
        .watch(&root, RecursiveMode::NonRecursive)
        .map_err(|error| error.to_string())?;

    // Managed state keeps the watcher alive for the rest of the application's life.
    app.manage(std::sync::Mutex::new(watcher));
    Ok(())
}

#[tauri::command(async)]
pub fn get_themes_dir(app: tauri::AppHandle) -> Result<String, String> {
    let dir = themes_root(&app)?;
    Ok(dir.to_string_lossy().into_owned())
}

#[tauri::command(async)]
pub fn list_themes(app: tauri::AppHandle) -> Result<Vec<ThemeFile>, String> {
    let root = themes_root(&app)?;
    list_themes_at(&root)
}

#[tauri::command(async)]
pub fn read_theme(app: tauri::AppHandle, file: String) -> Result<Option<String>, String> {
    let root = themes_root(&app)?;
    read_theme_at(&root, &file)
}

#[tauri::command(async)]
pub fn write_theme(app: tauri::AppHandle, file: String, payload: String) -> Result<(), String> {
    let root = themes_root(&app)?;
    write_theme_at(&root, &file, &payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const VALID: &str = r##"{
        "format": "typst-ide-color-scheme",
        "formatVersion": 1,
        "name": "Test",
        "light": { "--bg": "#ffffff" }
    }"##;

    #[test]
    fn installs_bundled_themes_without_overwriting() {
        let root = tempdir().unwrap();
        install_bundled_themes(root.path());

        let themes = list_themes_at(root.path()).unwrap();
        assert_eq!(themes.len(), BUNDLED_THEMES.len());
        for theme in themes {
            let doc: serde_json::Value = serde_json::from_str(&theme.content).unwrap();
            assert_eq!(doc["format"], FORMAT_ID);
            assert_eq!(doc["formatVersion"], FORMAT_VERSION);
            assert!(doc["name"].as_str().is_some());
            assert!(doc["light"].is_object() || doc["dark"].is_object());
        }

        let file = BUNDLED_THEMES[0].0;
        std::fs::write(root.path().join(file), "customized").unwrap();
        install_bundled_themes(root.path());
        assert_eq!(
            read_theme_at(root.path(), file).unwrap().as_deref(),
            Some("customized")
        );
    }

    #[test]
    fn updates_bundled_themes_only_when_unedited() {
        let root = tempdir().unwrap();
        let old = "old bundled version";
        let previous = [fnv1a(old.as_bytes())];

        std::fs::write(root.path().join("a.json"), old).unwrap();
        install_bundled_theme(root.path(), "a.json", VALID, &previous);
        assert_eq!(
            read_theme_at(root.path(), "a.json").unwrap().as_deref(),
            Some(VALID)
        );

        std::fs::write(root.path().join("b.json"), "edited by the user").unwrap();
        install_bundled_theme(root.path(), "b.json", VALID, &previous);
        assert_eq!(
            read_theme_at(root.path(), "b.json").unwrap().as_deref(),
            Some("edited by the user")
        );
    }

    #[test]
    fn previous_hashes_are_not_the_current_themes() {
        for &(file, payload) in BUNDLED_THEMES {
            assert!(
                !PREVIOUS_BUNDLED_HASHES.contains(&fnv1a(payload.as_bytes())),
                "{file}: current content listed as previous"
            );
        }
        // Known value: FNV-1a of "a".
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn validates_file_names() {
        assert!(validate_theme_file("default.json").is_ok());
        assert!(validate_theme_file("My theme.json").is_ok());
        assert!(validate_theme_file("../evil.json").is_err());
        assert!(validate_theme_file("sub/theme.json").is_err());
        assert!(validate_theme_file("theme.txt").is_err());
        assert!(validate_theme_file(".json").is_err());
    }

    #[test]
    fn writes_reads_and_lists_themes() {
        let root = tempdir().unwrap();
        write_theme_at(root.path(), "default.json", VALID).unwrap();
        assert_eq!(
            read_theme_at(root.path(), "default.json")
                .unwrap()
                .as_deref(),
            Some(VALID)
        );
        let themes = list_themes_at(root.path()).unwrap();
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].file, "default.json");
    }

    #[test]
    fn missing_theme_is_none() {
        let root = tempdir().unwrap();
        assert!(
            read_theme_at(root.path(), "missing.json")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rejects_invalid_documents() {
        let root = tempdir().unwrap();
        assert!(write_theme_at(root.path(), "bad.json", "not json").is_err());
        assert!(
            write_theme_at(
                root.path(),
                "bad.json",
                r#"{"format":"other","formatVersion":1}"#
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn ignores_symlinks() {
        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let target = outside.path().join("target.json");
        std::fs::write(&target, VALID).unwrap();
        std::os::unix::fs::symlink(&target, root.path().join("link.json")).unwrap();

        assert!(read_theme_at(root.path(), "link.json").is_err());
        assert!(list_themes_at(root.path()).unwrap().is_empty());
    }
}
