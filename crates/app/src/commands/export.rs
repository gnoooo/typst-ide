// PDF export commands

use crate::commands::preview::{ActiveFile, sources};
use typst_ide_core::compiler::{
    ImageFormat, PdfExport, PdfExportError, catch_panic, compile_to_images, compile_to_pdf,
};

use crate::commands::project_paths::compile_root;
use crate::i18n;
use crate::state::PdfExportPathState;
use tauri::Manager;
use tauri::Runtime;

/// Opens a native "Save as" dialog filtered to PDF files,
/// anchors the chosen path Rust-side (the only destination `export_pdf` will ever
/// write to) and returns it for display, or `null` if the user cancelled.
/// Calling it again re-anchors: the user can change the destination freely.
#[tauri::command]
pub async fn pick_pdf_path(app: tauri::AppHandle) -> Option<String> {
    let picked = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.export.save_pdf_title"))
            .add_filter(i18n::t("backend.dialog.pdf_filter"), &["pdf"])
            .save_file()
            .map(|p| ensure_pdf_extension(&p.to_string_lossy()))
    })
    .await
    .unwrap_or(None);

    if let Some(path) = &picked
        && let Some(state) = app.try_state::<PdfExportPathState>()
        && let Ok(mut anchor) = state.0.lock()
    {
        // The file usually does not exist yet, so canonicalize may fail:
        // fall back to the dialog path, whose directory was picked natively.
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
        *anchor = Some(canonical);
    }
    picked
}

/// `rapport` -> `rapport.pdf` ; `rapport.PDF` / `rapport.Pdf` are kept as-is
/// (case-insensitive). Any other suffix is kept and `.pdf` appended, so the
/// resulting name always ends in `.pdf` exactly once.
fn ensure_pdf_extension(path: &str) -> String {
    if path.to_lowercase().ends_with(".pdf") {
        path.to_string()
    } else {
        format!("{path}.pdf")
    }
}

#[cfg(test)]
mod tests {
    use super::ensure_pdf_extension;

    #[test]
    fn pdf_extension_is_appended_when_missing() {
        assert_eq!(ensure_pdf_extension("rapport"), "rapport.pdf");
        assert_eq!(ensure_pdf_extension(""), ".pdf");
    }

    #[test]
    fn pdf_extension_is_kept_when_already_present() {
        assert_eq!(ensure_pdf_extension("doc.pdf"), "doc.pdf");
        assert_eq!(ensure_pdf_extension("Doc.PDF"), "Doc.PDF");
        assert_eq!(ensure_pdf_extension("DOC.Pdf"), "DOC.Pdf");
    }

    #[test]
    fn pdf_extension_is_appended_to_other_suffixes() {
        assert_eq!(ensure_pdf_extension("doc.txt"), "doc.txt.pdf");
        assert_eq!(ensure_pdf_extension("archive.tar.gz"), "archive.tar.gz.pdf");
    }
}

/// The message shown for a failed PDF export.
fn pdf_error_message(error: PdfExportError) -> String {
    match error {
        PdfExportError::Pages(part) => i18n::tf("backend.export.pdf_bad_pages", &[("part", &part)]),
        PdfExportError::NoPages(count) => i18n::tf(
            "backend.export.pdf_no_pages",
            &[("count", &count.to_string())],
        ),
        PdfExportError::TaggedPages(standard) => i18n::tf(
            "backend.export.pdf_tagged_pages",
            &[("standard", &standard)],
        ),
        PdfExportError::Standards(message) | PdfExportError::Document(message) => message,
    }
}

/// Checks the options of the PDF export dialog: `Err` says what is wrong.
#[tauri::command]
pub fn check_pdf_export(pdf: PdfExport) -> Result<(), String> {
    pdf.options().map(drop).map_err(pdf_error_message)
}

/// Compiles `source` (the main file, plus the `active` editor file, see
/// `render_preview`) to PDF, with the standards and pages of `pdf`, and
/// writes it to the Rust-anchored export path (set by `pick_pdf_path`).
/// Neither the destination nor the compile root comes from the frontend: a forged invoke cannot
/// choose where to write, nor widen the read sandbox (the invoke arguments are not consulted).
/// The root matches the preview's (`compile_root`): the anchored project when one is open,
/// otherwise the app data directory instead of the process current directory.
#[tauri::command]
pub async fn export_pdf<R: Runtime + 'static>(
    app: tauri::AppHandle<R>,
    source: String,
    main_path: Option<String>,
    active: Option<ActiveFile>,
    pdf: Option<PdfExport>,
) -> Result<(), String> {
    let pdf = pdf.unwrap_or_default();
    let dest = {
        let state = app.state::<PdfExportPathState>();
        let anchor = state
            .0
            .lock()
            .map_err(|_| i18n::t("backend.export.state_poisoned"))?;
        anchor
            .clone()
            .ok_or_else(|| i18n::t("backend.export.no_destination"))?
    };
    let root = Some(compile_root(&app).to_string_lossy().into_owned());
    tauri::async_runtime::spawn_blocking(move || {
        let sources = sources(&main_path, &source, &active);
        let bytes = catch_panic(|| compile_to_pdf(root.as_deref(), sources, &pdf))
            .map_err(|error| i18n::tf("backend.preview.typst_panic", &[("error", &error)]))?
            .map_err(pdf_error_message)?;
        typst_ide_core::fs::write_atomic(dest, &bytes).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Result of an image export: how many files were written, and the first.
#[derive(serde::Serialize)]
pub struct ImageExport {
    pub count: usize,
    pub first: String,
}

/// File of page `index` (0-based) out of `count`: the chosen path itself for
/// a single page, `name-1.ext`, `name-2.ext`... otherwise (zero-padded so the
/// files sort in page order).
fn page_image_path(chosen: &std::path::Path, index: usize, count: usize) -> std::path::PathBuf {
    if count == 1 {
        return chosen.to_path_buf();
    }
    let stem = chosen
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = chosen
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    let width = count.to_string().len();
    chosen.with_file_name(format!("{stem}-{:0width$}.{ext}", index + 1))
}

/// Files an image export of `count` pages to `chosen` would put at risk:
/// the page files that already exist (except `chosen` itself when the save
/// dialog already asked about it), and the numbered files of a previous,
/// longer export that will stay next to the new ones.
fn files_at_risk(
    chosen: &std::path::Path,
    confirmed: bool,
    count: usize,
) -> (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>) {
    let existing = (0..count)
        .map(|index| page_image_path(chosen, index, count))
        .filter(|path| !(confirmed && path == chosen) && path.exists())
        .collect();
    let mut stale = Vec::new();
    if count > 1
        && let (Some(dir), Some(stem), Some(ext)) = (
            chosen.parent(),
            chosen.file_stem().and_then(|s| s.to_str()),
            chosen.extension().and_then(|e| e.to_str()),
        )
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let number = name
                .strip_prefix(stem)
                .and_then(|rest| rest.strip_prefix('-'))
                .and_then(|rest| rest.rsplit_once('.'))
                .filter(|(_, e)| e.eq_ignore_ascii_case(ext))
                .and_then(|(n, _)| n.parse::<usize>().ok());
            if number.is_some_and(|n| n > count) {
                stale.push(entry.path());
            }
        }
        stale.sort();
    }
    (existing, stale)
}

/// Names of `paths`, at most a few, for a dialog.
fn file_list(paths: &[std::path::PathBuf]) -> String {
    const SHOWN: usize = 5;
    let mut names: Vec<String> = paths
        .iter()
        .take(SHOWN)
        .map(|p| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    if paths.len() > SHOWN {
        names.push(i18n::tf(
            "backend.export.images_more",
            &[("count", &(paths.len() - SHOWN).to_string())],
        ));
    }
    names.join(", ")
}

/// Asks before replacing existing page files (and says which files of a
/// previous export stay). True to go on.
fn confirm_overwrite(existing: &[std::path::PathBuf], stale: &[std::path::PathBuf]) -> bool {
    let mut parts = Vec::new();
    if !existing.is_empty() {
        parts.push(i18n::tf(
            "backend.export.images_overwrite",
            &[("files", &file_list(existing))],
        ));
    }
    if !stale.is_empty() {
        parts.push(i18n::tf(
            "backend.export.images_stale",
            &[("files", &file_list(stale))],
        ));
    }
    parts.push(i18n::t("backend.export.images_continue"));
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title(i18n::t("backend.export.save_images_title"))
        .set_description(parts.join("\n\n"))
        .set_buttons(rfd::MessageButtons::OkCancel)
        .show()
        == rfd::MessageDialogResult::Ok
}

/// Exports every page as an image (`format`: `svg` or `png`, see
/// `ImageFormat`). The destination is chosen in a native dialog opened here:
/// like `export_pdf`, the frontend cannot choose where files are written.
/// `None` when the dialog was cancelled.
#[tauri::command]
pub async fn export_images<R: Runtime + 'static>(
    app: tauri::AppHandle<R>,
    source: String,
    main_path: Option<String>,
    active: Option<ActiveFile>,
    format: ImageFormat,
) -> Result<Option<ImageExport>, String> {
    let ext = format.extension();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title(i18n::t("backend.export.save_images_title"))
            .add_filter(ext.to_uppercase(), &[ext])
            .save_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    // The dialog itself asked before replacing `picked`.
    let confirmed = picked
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext));
    let chosen = if confirmed {
        picked
    } else {
        let mut name = picked.into_os_string();
        name.push(format!(".{ext}"));
        name.into()
    };

    let root = Some(compile_root(&app).to_string_lossy().into_owned());
    tauri::async_runtime::spawn_blocking(move || {
        let sources = sources(&main_path, &source, &active);
        let images = catch_panic(|| compile_to_images(root.as_deref(), sources, format))
            .map_err(|error| i18n::tf("backend.preview.typst_panic", &[("error", &error)]))??;
        let count = images.len();
        let (existing, stale) = files_at_risk(&chosen, confirmed, count);
        if (!existing.is_empty() || !stale.is_empty()) && !confirm_overwrite(&existing, &stale) {
            return Ok(None);
        }
        for (index, bytes) in images.iter().enumerate() {
            typst_ide_core::fs::write_atomic(page_image_path(&chosen, index, count), bytes)
                .map_err(|e| e.to_string())?;
        }
        Ok(Some(ImageExport {
            count,
            first: page_image_path(&chosen, 0, count)
                .to_string_lossy()
                .into_owned(),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod image_tests {
    use super::{files_at_risk, page_image_path};
    use std::path::Path;

    #[test]
    fn existing_and_stale_page_files_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let chosen = dir.path().join("report.png");
        for name in [
            "report-1.png",
            "report-4.PNG",
            "report-5.png",
            "report-x.png",
            "other-9.png",
        ] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let (existing, stale) = files_at_risk(&chosen, true, 3);
        assert_eq!(existing, [dir.path().join("report-1.png")]);
        assert_eq!(
            stale,
            [
                dir.path().join("report-4.PNG"),
                dir.path().join("report-5.png")
            ]
        );
        // A single page writes `chosen`: the dialog already asked about it.
        std::fs::write(&chosen, "").unwrap();
        assert_eq!(files_at_risk(&chosen, true, 1), (vec![], vec![]));
        assert_eq!(files_at_risk(&chosen, false, 1).0, [chosen]);
    }

    #[test]
    fn pages_get_numbered_names_sorting_in_order() {
        let chosen = Path::new("/out/report.png");
        assert_eq!(page_image_path(chosen, 0, 1), Path::new("/out/report.png"));
        assert_eq!(
            page_image_path(chosen, 0, 3),
            Path::new("/out/report-1.png")
        );
        assert_eq!(
            page_image_path(chosen, 8, 12),
            Path::new("/out/report-09.png")
        );
    }
}
