// Local templates management commands
//
// Templates are stored in the OS config directory, under a `templates/` subfolder:
//   Linux:   ~/.config/io.github.gnoooo.typst-ide/templates/
//   Windows: %APPDATA%\io.github.gnoooo.typst-ide\templates\
//
// Each template lives in its own directory:
//   templates/<name>/lib.typ      mandatory entry file of the template
//   templates/<name>/test.typ     optional example usage
//   templates/<name>/images/      dedicated images
//   templates/<name>/fonts/       optional fonts (stored/copied, but not loaded by the compiler)

use std::path::{Path, PathBuf};
use tauri::Manager;

use super::fs::validate_name_segment;
use crate::i18n;

/// Returns the absolute path of the templates root directory, creating it if needed.
pub(crate) fn templates_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("templates");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Validates a template name: must be a single path component, without separators
/// or traversal sequences, and without characters invalid on common file systems.
pub(crate) fn validate_template_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err(i18n::t("backend.templates.empty_name"));
    }
    if name == "." || name == ".." {
        return Err(i18n::t("backend.templates.invalid_name"));
    }
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return Err(i18n::t("backend.templates.invalid_chars"));
    }
    Ok(())
}

/// Returns the directory of a single template, after validating its name.
fn template_dir(app: &tauri::AppHandle, name: &str) -> Result<PathBuf, String> {
    validate_template_name(name)?;
    Ok(templates_root(app)?.join(name))
}

#[derive(serde::Serialize)]
pub struct TemplateInfo {
    name: String,
    has_lib: bool,
    has_test: bool,
    has_images: bool,
    has_fonts: bool,
}

/// Returns the absolute path of the templates root folder.
#[tauri::command(async)]
pub fn get_templates_dir(app: tauri::AppHandle) -> Result<String, String> {
    let dir = templates_root(&app)?;
    Ok(dir.to_string_lossy().into_owned())
}

/// Lists every template in the templates directory.
#[tauri::command(async)]
pub fn list_templates(app: tauri::AppHandle) -> Result<Vec<TemplateInfo>, String> {
    let root = templates_root(&app)?;
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let tdir = entry.path();
        if !tdir.is_dir() {
            continue;
        }
        out.push(TemplateInfo {
            name: entry.file_name().to_string_lossy().into_owned(),
            has_lib: tdir.join("lib.typ").is_file(),
            has_test: tdir.join("test.typ").is_file(),
            has_images: tdir.join("images").is_dir(),
            has_fonts: tdir.join("fonts").is_dir(),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Creates a new template directory with `lib.typ` (and optional `test.typ`),
/// plus the `images/` and `fonts/` subfolders. Optional `images`/`fonts` lists
/// contain absolute source paths copied into the corresponding subfolders.
#[tauri::command(async)]
pub fn create_template(
    app: tauri::AppHandle,
    name: String,
    lib_typ: String,
    test_typ: Option<String>,
    images: Option<Vec<String>>,
    fonts: Option<Vec<String>>,
) -> Result<(), String> {
    let dir = template_dir(&app, &name)?;
    if dir.exists() {
        return Err(i18n::tf(
            "backend.templates.already_exists",
            &[("name", &name)],
        ));
    }
    std::fs::create_dir_all(dir.join("images")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir.join("fonts")).map_err(|e| e.to_string())?;
    write_template_files(&dir, &lib_typ, test_typ.as_deref())?;
    if let Some(files) = images {
        copy_assets(&dir.join("images"), &files)?;
    }
    if let Some(files) = fonts {
        copy_assets(&dir.join("fonts"), &files)?;
    }
    Ok(())
}

#[derive(serde::Serialize)]
pub struct TemplateContent {
    lib_typ: String,
    test_typ: Option<String>,
}

/// Reads the content of `lib.typ` (and `test.typ` if present) for editing.
#[tauri::command(async)]
pub fn read_template(app: tauri::AppHandle, name: String) -> Result<TemplateContent, String> {
    let dir = template_dir(&app, &name)?;
    if !dir.exists() {
        return Err(i18n::tf("backend.templates.not_found", &[("name", &name)]));
    }
    let lib_typ = std::fs::read_to_string(dir.join("lib.typ")).map_err(|e| e.to_string())?;
    let test_typ = std::fs::read_to_string(dir.join("test.typ")).ok();
    Ok(TemplateContent { lib_typ, test_typ })
}

/// Updates the content of `lib.typ` and `test.typ` of an existing template.
/// Passing `None` for `test_typ` removes any existing `test.typ`.
#[tauri::command(async)]
pub fn update_template(
    app: tauri::AppHandle,
    name: String,
    lib_typ: String,
    test_typ: Option<String>,
) -> Result<(), String> {
    let dir = template_dir(&app, &name)?;
    if !dir.exists() {
        return Err(i18n::tf("backend.templates.not_found", &[("name", &name)]));
    }
    write_template_files(&dir, &lib_typ, test_typ.as_deref())?;
    Ok(())
}

/// Renames a template directory.
#[tauri::command(async)]
pub fn rename_template(
    app: tauri::AppHandle,
    name: String,
    new_name: String,
) -> Result<(), String> {
    // `name` joins under `templates_root` directly, it MUST be a single
    // path segment, otherwise `..` would let it escape the templates
    // directory. (`new_name` is validated inside `template_dir`.)
    validate_name_segment(&name)?;
    let root = templates_root(&app)?;
    let old = root.join(&name);
    let new = template_dir(&app, &new_name)?;
    if !old.exists() {
        return Err(i18n::tf("backend.templates.not_found", &[("name", &name)]));
    }
    if new.exists() {
        return Err(i18n::tf(
            "backend.templates.already_exists",
            &[("name", &new_name)],
        ));
    }
    std::fs::rename(&old, &new).map_err(|e| e.to_string())?;
    Ok(())
}

/// Deletes a template directory and all its content.
#[tauri::command(async)]
pub fn delete_template(app: tauri::AppHandle, name: String) -> Result<(), String> {
    let dir = template_dir(&app, &name)?;
    if !dir.exists() {
        return Err(i18n::tf("backend.templates.not_found", &[("name", &name)]));
    }
    std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(())
}

/// Copies the full template folder (keeping its original name) into `dest_dir`,
/// so it can be imported from a project via `#import "<name>/lib.typ": *`.
/// If the destination folder already exists and `overwrite` is true, it is
/// replaced (re-inserting the template updates it in the project).
/// Returns the path of the copied folder.
#[tauri::command(async)]
pub fn copy_template_to_project(
    app: tauri::AppHandle,
    template_name: String,
    dest_dir: String,
    overwrite: Option<bool>,
) -> Result<String, String> {
    validate_name_segment(&template_name)?;
    let src = template_dir(&app, &template_name)?;
    if !src.exists() {
        return Err(i18n::tf(
            "backend.templates.not_found",
            &[("name", &template_name)],
        ));
    }
    // dest_dir comes from the frontend, constrain it to the registered roots
    // like every other filesystem command
    let dest_base = super::fs::check_in_roots(&app, &dest_dir)?;
    if dest_base.as_os_str().is_empty() {
        return Err(i18n::t("backend.templates.empty_destination"));
    }
    let dest = dest_base.join(&template_name);
    if dest.exists() && !overwrite.unwrap_or(false) {
        return Err(i18n::tf(
            "backend.templates.folder_exists_in_project",
            &[("name", &template_name)],
        ));
    }
    copy_dir_replacing(&src, &dest)?;
    Ok(dest.to_string_lossy().into_owned())
}

/// Copies `src` to `dest`, replacing an existing `dest` only once the copy is
/// complete: the copy goes to a hidden staging sibling first, so a failed copy
/// (disk full, unreadable file) leaves the current `dest` untouched. The old
/// folder is moved aside before the swap and put back if the swap fails.
/// Also correct when `src` and `dest` are the same folder.
fn copy_dir_replacing(src: &Path, dest: &Path) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| i18n::t("backend.templates.empty_destination"))?;
    let name = dest
        .file_name()
        .ok_or_else(|| i18n::t("backend.templates.empty_destination"))?
        .to_string_lossy()
        .into_owned();
    let pid = std::process::id();
    let staging = parent.join(format!(".{name}.staging-{pid}"));
    let backup = parent.join(format!(".{name}.old-{pid}"));
    // Leftovers of a previous crash of this same pid are never user data.
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&backup);

    if let Err(error) = crate::commands::fs::copy_dir_recursive(src, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    let had_dest = std::fs::symlink_metadata(dest).is_ok();
    if had_dest && let Err(error) = std::fs::rename(dest, &backup) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error.to_string());
    }
    if let Err(error) = std::fs::rename(&staging, dest) {
        if had_dest {
            let _ = std::fs::rename(&backup, dest);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error.to_string());
    }
    if had_dest {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(())
}

/// Writes `lib.typ` (mandatory) and, depending on `test_typ`,
/// writes or removes `test.typ`.
fn write_template_files(dir: &Path, lib_typ: &str, test_typ: Option<&str>) -> Result<(), String> {
    // write_atomic (like themes.rs) avoids a truncated template on crash mid-write
    typst_ide_core::fs::write_atomic(dir.join("lib.typ"), lib_typ.as_bytes())
        .map_err(|e| e.to_string())?;
    match test_typ {
        Some(test) => {
            typst_ide_core::fs::write_atomic(dir.join("test.typ"), test.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        None => {
            let _ = std::fs::remove_file(dir.join("test.typ"));
        }
    }
    Ok(())
}

/// Copies absolute source paths (files or folders) into `dest_dir`.
/// Files keep their filename, folders are copied as-is (name preserved).
/// Existing entries with the same name are overwritten.
fn copy_assets(dest_dir: &Path, paths: &[String]) -> Result<(), String> {
    for src in paths {
        let src_path = Path::new(src);
        if !src_path.exists() {
            return Err(i18n::tf(
                "backend.templates.source_not_found",
                &[("path", src)],
            ));
        }
        // Sources must come from a picker the user interacted with; a
        // compromised frontend cannot feed arbitrary host paths here.
        if !crate::commands::fs::is_granted(src_path) {
            return Err(i18n::tf(
                "backend.templates.source_not_allowed",
                &[("path", src)],
            ));
        }
        let name = src_path
            .file_name()
            .ok_or_else(|| i18n::tf("backend.templates.invalid_path_name", &[("path", src)]))?;
        if src_path.is_dir() {
            crate::commands::fs::copy_dir_recursive(src_path, &dest_dir.join(name))?;
        } else {
            std::fs::copy(src_path, dest_dir.join(name)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn copy_dir_replacing_swaps_in_the_new_content() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("tpl");
        let dest = dir.path().join("project/tpl");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(src.join("lib.typ"), "new").unwrap();
        std::fs::write(dest.join("lib.typ"), "old").unwrap();
        std::fs::write(dest.join("stale.typ"), "stale").unwrap();

        super::copy_dir_replacing(&src, &dest).unwrap();

        assert_eq!(
            std::fs::read_to_string(dest.join("lib.typ")).unwrap(),
            "new"
        );
        assert!(!dest.join("stale.typ").exists());
        let leftovers: Vec<_> = std::fs::read_dir(dir.path().join("project"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("tpl")]);
    }

    #[test]
    fn copy_dir_replacing_onto_itself_keeps_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let tpl = dir.path().join("tpl");
        std::fs::create_dir_all(&tpl).unwrap();
        std::fs::write(tpl.join("lib.typ"), "keep").unwrap();

        super::copy_dir_replacing(&tpl, &tpl).unwrap();

        assert_eq!(
            std::fs::read_to_string(tpl.join("lib.typ")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn copy_dir_replacing_keeps_the_old_folder_when_the_copy_fails() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("project/tpl");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("lib.typ"), "old").unwrap();

        // A missing source makes the copy fail before anything is swapped.
        assert!(super::copy_dir_replacing(&dir.path().join("missing"), &dest).is_err());

        assert_eq!(
            std::fs::read_to_string(dest.join("lib.typ")).unwrap(),
            "old"
        );
    }
}
