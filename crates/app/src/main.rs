// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_paths;
mod commands;
mod i18n;
mod launch;
mod portal;
mod state;

#[cfg(test)]
mod tests;

use std::sync::Mutex;
use tauri::Emitter;
use tauri::Manager;
use typst_ide_core::database::{history_db, notes_db};

use commands::bibliography;
use commands::config;
use commands::db;
use commands::export;
use commands::format;
use commands::fs;
use commands::misc;
use commands::packages;
use commands::preview;
use commands::preview_window;
use commands::search;
use commands::spell;
use commands::templates;
use commands::themes;
use commands::update;
use state::{CompileState, HistoryDbState, NotesDbState, PdfExportPathState, ProjectRootState};

/// Initialises one of the SQLite databases, showing a native error dialog and
/// returning the error if anything goes wrong (instead of panicking).
fn init_db_with_dialog(
    label: &str,
    path: &std::path::Path,
    init: fn(&str) -> rusqlite::Result<rusqlite::Connection>,
) -> Result<rusqlite::Connection, Box<dyn std::error::Error>> {
    let path_str = path.to_str().ok_or_else(|| {
        i18n::tf(
            "backend.app.db_path_invalid",
            &[("label", label), ("path", &path.display().to_string())],
        )
    })?;
    init(path_str).map_err(|e| {
        let message = i18n::tf(
            "backend.app.db_init_failed",
            &[("label", label), ("error", &e.to_string())],
        );
        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(i18n::t("backend.app.title"))
            .set_description(message.as_str())
            .show();
        message.into()
    })
}

fn main() {
    // On Linux, WebKitGTK may try to use DMABuf/GPU compositing and fail on some systems.
    // Disable as a secondary defense (the real fix is not bundling Wayland libs in the AppImage).
    #[cfg(target_os = "linux")]
    {
        if std::env::var("WEBKIT_DISABLE_DMABUF_RENDERER").is_err() {
            // SAFETY: called before any threads are spawned (start of main, before Tauri init).
            unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
        }
    }

    // TEMPORARY MIGRATION (tag: `temp-migration-com.typst.ide`).
    // The app identifier changed from `com.typst.ide` to
    // `io.github.gnoooo.typst-ide`. Tauri creates the main window (and opens
    // the webview data directory) before the `setup` hook, so the legacy
    // directories must be copied here, before the builder starts.
    if let Err(error) = app_paths::migrate_legacy_data() {
        let message = i18n::tf("backend.app.migration_failed", &[("error", &error)]);
        eprintln!("{message}");
        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(i18n::t("backend.app.title"))
            .set_description(message.as_str())
            .show();
        std::process::exit(1);
    }

    // Rendered preview pages reference their images by URL, served below.
    typst_ide_core::compiler::set_preview_image_base(preview::IMAGE_URL_BASE);

    // A `.typ` file or a folder given on the command line (a double-click in
    // the file manager) is granted like a picked folder, and the main window
    // opens it once its interface is ready (`take_launch_project`).
    let launch_project = launch::from_args(std::env::args_os().skip(1));
    if let Some(project) = &launch_project {
        fs::register_granted_path(std::path::Path::new(&project.dir));
    }

    tauri::Builder::default()
        .manage(launch::LaunchState(Mutex::new(launch_project)))
        .register_asynchronous_uri_scheme_protocol(
            preview::IMAGE_SCHEME,
            preview::serve_preview_image,
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;

            let note_db_path = data_dir.join("notes.db");
            let notes_label = i18n::t("backend.app.notes_db_label");
            let note_conn = init_db_with_dialog(&notes_label, &note_db_path, notes_db::init_db)?;

            let history_db_path = data_dir.join("history.db");
            let history_label = i18n::t("backend.app.history_db_label");
            let history_conn =
                init_db_with_dialog(&history_label, &history_db_path, history_db::init_db)?;

            // Notes used to be linked by a hash of the path string exactly as
            // the frontend sent it, so the same folder reached through a
            // trailing slash, a `.` segment or a symlink lost its notes. The
            // hash now normalizes the path textually; this migration re-links
            // the notes written by previous versions once per notes database
            // (`PRAGMA user_version`). Running it on every launch would be
            // unsafe: the history can change (a folder moved, replaced by a
            // symlink or reused by another project) and a later run could
            // attach a project's notes to the wrong project. It needs both
            // databases, and a failure must never stop the app from starting.
            match history_db::get_history(&history_conn) {
                Ok(entries) => {
                    let history_paths: Vec<String> =
                        entries.into_iter().map(|entry| entry.path).collect();
                    match notes_db::migrate_project_ids_once(&note_conn, &history_paths) {
                        Ok(0) => {}
                        Ok(updated) => eprintln!(
                            "Notes: re-linked {updated} note(s) to their normalized project id"
                        ),
                        // A failure leaves the completion marker unset: the
                        // next launch retries instead of silently skipping it.
                        Err(error) => eprintln!("Notes: project id migration failed: {error}"),
                    }
                }
                Err(error) => {
                    eprintln!("Notes: cannot read the history to migrate project ids: {error}")
                }
            }

            app.manage(NotesDbState(Mutex::new(note_conn)));

            // "Recent projects" must keep working after a restart: the FS
            // sandbox only accepts user-picked paths, so re-grant the paths
            // stored in the history. `register_granted_path` ignores paths
            // that cannot be canonicalized (deleted/moved folders), they are
            // simply not granted and the frontend asks the user to pick them
            // again.
            for path in history_db::get_granted_paths(&history_conn).unwrap_or_default() {
                fs::register_granted_path(std::path::Path::new(&path));
            }
            app.manage(HistoryDbState(Mutex::new(history_conn)));

            app.manage(CompileState::new());

            // The completion of `@preview` imports proposes the packages of
            // the index kept by the package browser (read now, without the
            // network, and downloaded when an import needs a newer one).
            if let Ok(cache) = commands::packages::index_cache_file(app.handle()) {
                typst_ide_core::universe::enable_completion(cache);
            }

            // A first `#import` of a package downloads it during the compile:
            // the main window shows its progress instead of a frozen preview.
            let handle = app.handle().clone();
            typst_ide_core::set_download_observer(move |event| {
                use typst_ide_core::DownloadEvent;
                let payload = match event {
                    DownloadEvent::Started { package } => {
                        serde_json::json!({ "package": package, "state": "started" })
                    }
                    DownloadEvent::Progress {
                        package,
                        received,
                        total,
                    } => serde_json::json!({
                        "package": package,
                        "state": "progress",
                        "received": received,
                        "total": total,
                    }),
                    DownloadEvent::Finished { package, ok } => serde_json::json!({
                        "package": package,
                        "state": if *ok { "done" } else { "failed" },
                    }),
                };
                let _ = handle.emit_to("main", "package:download", payload);
            });

            // FS sandbox + PDF export anchors, filled by open/create_project
            // and pick_pdf_path respectively. Never set from frontend args.
            app.manage(ProjectRootState(Mutex::new(None)));
            app.manage(PdfExportPathState(Mutex::new(None)));

            // Theme hot reload is cosmetic: never prevent startup if the OS
            // cannot create a filesystem watcher.
            if let Err(error) = themes::watch_themes(app.handle()) {
                eprintln!("Themes: cannot watch theme files: {error}");
            }

            // Tutorial window on first launch (flag = already shown once)
            let tutorial_flag = data_dir.join("tutorial_seen");
            if !tutorial_flag.exists() {
                let result = tauri::WebviewWindowBuilder::new(
                    app,
                    "tutorial",
                    tauri::WebviewUrl::App("tutorial.html".into()),
                )
                .title(i18n::t("backend.app.title"))
                .inner_size(980.0, 700.0)
                .min_inner_size(640.0, 480.0)
                .build();
                match result {
                    Ok(_) => {
                        let _ = std::fs::write(&tutorial_flag, "");
                    }
                    Err(e) => eprintln!("Failed to open tutorial window: {e}"),
                }
            }

            Ok(())
        })
        // When the preview window is destroyed (close button or "re-embed"),
        // tell the main window to restore the classic split layout. The Rust
        // event is more reliable than a JS farewell message: it also fires
        // on abrupt destruction.
        .on_window_event(|window, event| {
            if window.label() == preview_window::PREVIEW_WINDOW_LABEL
                && matches!(event, tauri::WindowEvent::Destroyed)
            {
                let _ = window
                    .app_handle()
                    .emit(preview_window::PREVIEW_WINDOW_CLOSED_EVENT, ());
            }
        })
        .invoke_handler(tauri::generate_handler![
            preview::render_preview,
            preview::preview_pages,
            preview::preview_jump,
            preview::invalidate_file_cache,
            preview::resolve_preview_click,
            preview::complete,
            preview::hover,
            preview::definition,
            format::format_document,
            search::search_in_project,
            search::replace_in_project,
            packages::package_index,
            packages::package_local_versions,
            spell::spell_check,
            spell::spell_suggest,
            spell::spell_add_word,
            spell::spell_preload,
            spell::spell_detect,
            update::check_update,
            update::update_check_default,
            export::export_images,
            fs::open_folder_dialog,
            fs::create_project,
            fs::open_project,
            launch::take_launch_project,
            fs::activate_project,
            fs::read_file,
            fs::save_file,
            fs::rename_file,
            fs::list_directory,
            fs::create_dir,
            fs::delete_file_or_dir,
            fs::import_file_dialog,
            fs::import_image_dialog,
            fs::import_folder_dialog,
            fs::pick_files,
            fs::replace_file,
            fs::reveal_in_file_manager,
            fs::read_image_as_base64,
            fs::save_data_image,
            fs::file_hash,
            fs::file_stat,
            portal::is_sandboxed,
            db::add_note,
            db::get_all_notes,
            db::delete_note,
            db::update_note,
            db::get_global_notes,
            db::get_project_notes,
            db::get_current_project_id,
            db::add_history_entry,
            db::get_history,
            db::delete_history_entry,
            db::update_history_entry,
            bibliography::create_bib_file_if_missing,
            bibliography::parse_bib_file,
            bibliography::add_entry_to_bib,
            bibliography::get_project_bibliographies,
            bibliography::replace_whole_bib_source,
            bibliography::delete_whole_bib_source,
            bibliography::delete_bib_source_value,
            export::pick_pdf_path,
            export::export_pdf,
            export::check_pdf_export,
            misc::set_webview_zoom,
            misc::system_lang,
            i18n::set_language,
            misc::font_exists,
            misc::suggest_font,
            templates::get_templates_dir,
            templates::list_templates,
            templates::create_template,
            templates::read_template,
            templates::update_template,
            templates::rename_template,
            templates::delete_template,
            templates::copy_template_to_project,
            config::export_config,
            config::import_config,
            config::collect_export_data,
            config::import_notes_data,
            config::import_history_data,
            config::import_templates_data,
            themes::get_themes_dir,
            themes::list_themes,
            themes::read_theme,
            themes::write_theme,
            preview_window::ensure_preview_window,
            preview_window::close_preview_window,
            preview_window::preview_window_status
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
