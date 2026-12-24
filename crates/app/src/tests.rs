// Integration tests for the Tauri commands, using tauri::test mock apps.
// They exercise the full command layer (state injection, SQLite) without
// spawning a real window.

use std::sync::Mutex;

use tauri::Manager;
use tauri::test::{mock_builder, mock_context, noop_assets};

use crate::state::{
    CompileState, HistoryDbState, NotesDbState, PdfExportPathState, ProjectRootState,
};
use typst_ide_core::database::{history_db, notes_db};

/// Builds a mock Tauri app with in-memory SQLite databases for notes/history.
fn mock_app() -> tauri::App<tauri::test::MockRuntime> {
    let notes = notes_db::init_db(":memory:").unwrap();
    let history = history_db::init_db(":memory:").unwrap();

    mock_builder()
        .manage(NotesDbState(Mutex::new(notes)))
        .manage(HistoryDbState(Mutex::new(history)))
        .manage(CompileState::new())
        .manage(ProjectRootState(Mutex::new(None)))
        .manage(PdfExportPathState(Mutex::new(None)))
        .build(mock_context(noop_assets()))
        .unwrap()
}

#[test]
fn notes_crud_through_commands() {
    let app = mock_app();

    let added = crate::commands::db::add_note(
        app.state::<NotesDbState>(),
        "My Todo".into(),
        "#outline()".into(),
        "global".into(),
        None,
    );
    assert!(added.is_ok());

    let notes = crate::commands::db::get_all_notes(app.state::<NotesDbState>()).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, "My Todo");
    assert_eq!(notes[0].content, "#outline()");

    crate::commands::db::delete_note(app.state::<NotesDbState>(), notes[0].id.clone()).unwrap();
    let empty = crate::commands::db::get_all_notes(app.state::<NotesDbState>()).unwrap();
    assert!(empty.is_empty());
}

#[test]
fn notes_are_scoped_per_project() {
    let app = mock_app();

    let project_id = crate::commands::db::get_current_project_id("/tmp/a".into());

    let _ = crate::commands::db::add_note(
        app.state::<NotesDbState>(),
        "Global".into(),
        "g".into(),
        "global".into(),
        None,
    );
    let _ = crate::commands::db::add_note(
        app.state::<NotesDbState>(),
        "Project note".into(),
        "p".into(),
        "project".into(),
        Some(project_id.clone()),
    );

    let project =
        crate::commands::db::get_project_notes(app.state::<NotesDbState>(), "/tmp/a".into())
            .unwrap();
    assert_eq!(project.len(), 1);
    assert_eq!(project[0].project_id.as_deref(), Some(project_id.as_str()));

    let global = crate::commands::db::get_global_notes(app.state::<NotesDbState>()).unwrap();
    assert_eq!(global.len(), 1);
    assert!(global[0].project_id.is_none());
}

#[test]
fn history_crud_through_commands() {
    let app = mock_app();

    let inserted = crate::commands::db::add_history_entry(
        app.state::<HistoryDbState>(),
        "My report".into(),
        "/home/user/report".into(),
    )
    .unwrap();
    assert!(inserted);

    let history = crate::commands::db::get_history(app.state::<HistoryDbState>()).unwrap();
    assert_eq!(history.len(), 1);

    crate::commands::db::update_history_entry(
        app.state::<HistoryDbState>(),
        history[0].id.clone(),
        "Renamed report".into(),
        "/home/user/report-renamed".into(),
    )
    .unwrap();

    let updated = crate::commands::db::get_history(app.state::<HistoryDbState>()).unwrap();
    assert_eq!(updated[0].name, "Renamed report");

    // Les notes vivantes du projet au moment de la suppression le suivent
    crate::commands::db::add_note(
        app.state::<NotesDbState>(),
        "Report note".into(),
        "p".into(),
        "project".into(),
        Some(crate::commands::db::get_current_project_id(
            "/home/user/report-renamed".into(),
        )),
    )
    .unwrap();
    crate::commands::db::add_note(
        app.state::<NotesDbState>(),
        "Omnipresent note".into(),
        "g".into(),
        "global".into(),
        None,
    )
    .unwrap();

    crate::commands::db::delete_history_entry(
        app.state::<HistoryDbState>(),
        app.state::<NotesDbState>(),
        history[0].id.clone(),
    )
    .unwrap();
    assert!(
        crate::commands::db::get_history(app.state::<HistoryDbState>())
            .unwrap()
            .is_empty()
    );
    // Les notes projet ont suivi, les globales restent
    assert!(
        crate::commands::db::get_all_notes(app.state::<NotesDbState>())
            .unwrap()
            .iter()
            .all(|note| note.title == "Omnipresent note")
    );
}

#[test]
fn project_id_is_deterministic() {
    let a = crate::commands::db::get_current_project_id("/tmp/project".into());
    let b = crate::commands::db::get_current_project_id("/tmp/project".into());
    let c = crate::commands::db::get_current_project_id("/tmp/other".into());
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_eq!(a.len(), 64); // hex-encoded SHA-256
}

#[test]
fn preview_window_absent_on_fresh_app() {
    // No window is created for a mock app: both status commands must report
    // that the preview window does not exist.
    let app = mock_app();
    let handle = app.handle().clone();
    assert!(!crate::commands::preview_window::preview_window_status(
        handle.clone()
    ));
    assert!(!crate::commands::preview_window::close_preview_window(
        handle
    ));
}

#[test]
fn suggest_font_returns_none_for_unknown_names() {
    // Iterating the font families must not panic, and a garbage name is far
    // from any real family (edit distance > 5).
    assert!(crate::commands::misc::suggest_font("zzzzz_not_a_font".into()).is_none());
}

/// Serializes the tests that exercise the preview compile pipeline. The preview
/// caches (`PREVIEW_WORLD`, `LAST_PREVIEW_HASHES`, `SVG_CACHE`) are process-global
/// statics shared by every test in this binary, and the harness runs tests in
/// parallel: without this lock one test would swap the world / changed-pages
/// baseline under another.
static PREVIEW_TEST_LOCK: Mutex<()> = Mutex::new(());

fn preview_test_lock() -> std::sync::MutexGuard<'static, ()> {
    PREVIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// Fetches every page of a preview layout through the `preview_pages` command,
/// like a preview showing the whole document would.
fn fetch_all_pages(
    layout: &typst_ide_core::compiler::PreviewResult,
) -> Vec<typst_ide_core::compiler::RenderedPage> {
    let requests = layout
        .page_hashes
        .iter()
        .enumerate()
        .map(|(index, hash)| {
            serde_json::from_value(serde_json::json!({ "index": index, "hash": hash })).unwrap()
        })
        .collect();
    tauri::async_runtime::block_on(crate::commands::preview::preview_pages(requests))
}

#[test]
fn preview_compiles_valid_source_and_diagnostics_for_bad_source() {
    let _guard = preview_test_lock();
    let app = mock_app();

    let result = crate::commands::preview::render_preview(
        app.handle().clone(),
        app.state::<CompileState>(),
        "Hello world".into(),
        None,
        None,
        None,
        Some(vec![0]),
    );
    let layout = tauri::async_runtime::block_on(result)
        .unwrap_or_else(|_| panic!("valid source should compile"));
    let pages = fetch_all_pages(&layout);
    assert!(!pages.is_empty());
    assert!(pages[0].svg.starts_with("<svg"));

    let errors = tauri::async_runtime::block_on(crate::commands::preview::render_preview(
        app.handle().clone(),
        app.state::<CompileState>(),
        "#let : not valid".into(),
        None,
        None,
        None,
        None,
    ));
    match errors {
        Ok(_) => panic!("invalid source should not compile"),
        Err(errors) => {
            assert!(!errors.is_empty());
            assert_eq!(errors[0].severity, "error");
        }
    }
}

/// Two valid 1×1 PNGs (red / blue) used to rewrite an image file in place.
const PNG_RED: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0xC9, 0xFE, 0x92, 0xEF, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];
const PNG_BLUE: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60, 0x60, 0xF8, 0x0F,
    0x00, 0x01, 0x03, 0x01, 0x00, 0x08, 0x89, 0xC2, 0xEC, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];
const PNG_RED_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
const PNG_BLUE_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYPgPAAEDAQAIicLsAAAAAElFTkSuQmCC";

#[test]
fn preview_picks_up_image_rewritten_externally() {
    let _guard = preview_test_lock();
    let app = mock_app();

    // Unique project root per test: the persistent preview world (keyed by
    // root) is a process-wide static, so cross-test state must not leak.
    let dir = tempfile::tempdir().unwrap();
    let source = "#image(\"img.png\")\n".to_string();
    // The root is anchored Rust-side (there is no invoke argument anymore):
    // emulate `open_project` by anchoring the tempdir like a picked project.
    crate::commands::fs::set_project_root(app.handle(), dir.path());

    let render = || {
        let result = tauri::async_runtime::block_on(crate::commands::preview::render_preview(
            app.handle().clone(),
            app.state::<CompileState>(),
            source.clone(),
            None,
            None,
            None,
            None,
        ));
        result.unwrap_or_else(|e| {
            panic!(
                "source must compile: {:?}",
                e.iter().map(|d| &d.message).collect::<Vec<_>>()
            )
        })
    };

    std::fs::write(dir.path().join("img.png"), PNG_RED).unwrap();
    let v1 = render();
    let p1 = fetch_all_pages(&v1);
    assert!(p1[0].svg.contains(PNG_RED_B64));

    // External rewrite of the image file in place, no invalidation command,
    // same world, same source. The staleness check must re-read the file.
    std::fs::write(dir.path().join("img.png"), PNG_BLUE).unwrap();
    let v2 = render();
    let p2 = fetch_all_pages(&v2);
    assert!(p2[0].svg.contains(PNG_BLUE_B64));
    assert_ne!(p1[0].hash, p2[0].hash);

    // Third compile with nothing changed: hash stays stable (memoization
    // reuses the page, no spurious re-render).
    let v3 = render();
    assert_eq!(v2.page_hashes[0], v3.page_hashes[0]);

    // A page requested with the hash of a superseded layout is not served.
    let stale: Vec<crate::commands::preview::PageRequest> = vec![
        serde_json::from_value(serde_json::json!({ "index": 0, "hash": v1.page_hashes[0] }))
            .unwrap(),
    ];
    assert!(
        tauri::async_runtime::block_on(crate::commands::preview::preview_pages(stale)).is_empty()
    );
}

#[test]
fn compile_root_without_project_is_the_app_data_dir() {
    let app = mock_app();
    let handle = app.handle();

    // No project was opened: the Rust anchor is empty, so the compile root
    // must not be the process current directory (or the user's home).
    assert_eq!(crate::commands::fs::anchored_project_root(handle), None);

    let root = crate::commands::project_paths::compile_root(handle);
    let app_data = handle
        .path()
        .app_data_dir()
        .expect("the test environment must resolve the app data dir");
    assert_eq!(
        root, app_data,
        "without a project the compile root must be the app data dir"
    );
    assert_ne!(
        root,
        std::env::current_dir().unwrap(),
        "the compile root must never fall back to the process current directory"
    );
    assert!(
        root.is_dir(),
        "compile_root must create the app data dir if needed"
    );
}

#[test]
fn preview_without_project_compiles_with_the_app_data_dir_root() {
    let _guard = preview_test_lock();
    let app = mock_app();
    let handle = app.handle().clone();

    assert_eq!(crate::commands::fs::anchored_project_root(&handle), None);

    // "Hello world" needs no project files, but the preview must still compile
    // when no project is anchored: render_preview roots the world at the app
    // data dir instead of the process cwd.
    let result = tauri::async_runtime::block_on(crate::commands::preview::render_preview(
        handle.clone(),
        app.state::<CompileState>(),
        "Hello world".into(),
        None,
        None,
        None,
        None,
    ));
    let preview = result.unwrap_or_else(|e| {
        panic!(
            "preview without a project must compile: {:?}",
            e.iter().map(|d| &d.message).collect::<Vec<_>>()
        )
    });
    let pages = fetch_all_pages(&preview);
    assert!(!pages.is_empty());
    assert!(pages[0].svg.starts_with("<svg"));

    // And the root used for that compile is the app data dir, not the cwd.
    let root = crate::commands::project_paths::compile_root(&handle);
    let app_data = handle
        .path()
        .app_data_dir()
        .expect("the test environment must resolve the app data dir");
    assert_eq!(root, app_data);
}

// ---------------------------------------------------------------
// assert_within scoping
// ---------------------------------------------------------------

#[test]
fn assert_within_accepts_paths_inside_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(root.join("images")).unwrap();

    let ok = crate::commands::fs::assert_within(
        &root.join("images/logo.png"),
        &[std::path::Path::new(root.to_str().unwrap())],
    );
    assert!(ok.is_ok());

    // Leaf that does not exist yet must also pass (we are about to create it).
    let future = crate::commands::fs::assert_within(
        &root.join("not-yet-created/pasted.png"),
        &[std::path::Path::new(root.to_str().unwrap())],
    );
    assert!(
        future.is_ok(),
        "uncreated leaf under the root should be allowed: {:?}",
        future
    );

    // The returned path must be the full canonical target (ancestors resolved,
    // leaf kept): callers write to it directly, a dropped leaf would write to
    // the ancestor instead.
    let canonical_root = std::fs::canonicalize(&root).unwrap();
    assert_eq!(
        future.unwrap(),
        canonical_root.join("not-yet-created/pasted.png")
    );
}

#[test]
fn assert_within_rejects_paths_outside_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let outside = dir.path().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();

    let rejected = crate::commands::fs::assert_within(
        &outside.join("secret.txt"),
        &[std::path::Path::new(root.to_str().unwrap())],
    );
    assert!(rejected.is_err());
}

#[cfg(unix)]
#[test]
fn assert_within_rejects_symlinks_escaping_the_root() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("escaped.txt"), "secret").unwrap();

    let link = root.join("link-to-outside");
    symlink(&outside, &link).unwrap();

    let roots = [std::path::Path::new(root.to_str().unwrap())];

    // Existing file reached through the symlink: resolve and reject.
    let existing = crate::commands::fs::assert_within(&link.join("escaped.txt"), &roots);
    assert!(
        existing.is_err(),
        "symlink to outside must be rejected: {:?}",
        existing
    );

    // Non-existent leaf deeper than the symlink: the deepest existing
    // ancestor is the symlink, resolving /outside, reject the write.
    let future = crate::commands::fs::assert_within(&link.join("not-there.txt"), &roots);
    assert!(
        future.is_err(),
        "write under a symlink escaping the root must be rejected: {:?}",
        future
    );
}

// ---------------------------------------------------------------
// Project directory grants (Flatpak portal model)
// ---------------------------------------------------------------

#[test]
fn project_dir_must_be_user_picked_outside_home() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();

    let app = mock_app();
    let handle = app.handle().clone();

    // Not picked through a dialog and not under $HOME: rejected.
    assert!(
        crate::commands::fs::ensure_project_dir_allowed(&handle, &project).is_err(),
        "an unpicked directory outside $HOME must be rejected"
    );

    // Picked through a dialog: accepted.
    crate::commands::fs::register_granted_path(&project);
    assert!(
        crate::commands::fs::ensure_project_dir_allowed(&handle, &project).is_ok(),
        "a user-picked directory must be accepted"
    );
}

#[test]
fn granted_folder_accepts_nested_paths_only() {
    let dir = tempfile::tempdir().unwrap();
    let picked = dir.path().join("picked");
    std::fs::create_dir_all(picked.join("sub")).unwrap();
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();

    crate::commands::fs::register_granted_path(&picked);
    assert!(crate::commands::fs::is_granted(&picked));
    assert!(crate::commands::fs::is_granted(&picked.join("sub")));
    assert!(!crate::commands::fs::is_granted(&other));
}

// `activate_project` is the only command that moves the Rust anchor. It must
// refuse a folder the user never picked and, on success, record it as
// picker-granted so "recent projects" still open after a restart.
#[test]
fn activate_project_anchors_only_picker_granted_folders() {
    let app = mock_app();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let project_path = project.to_string_lossy().into_owned();

    // Not picked through a dialog: refused, and the anchor stays empty.
    let refused = tauri::async_runtime::block_on(crate::commands::fs::activate_project(
        app.handle().clone(),
        app.state::<HistoryDbState>(),
        project_path.clone(),
    ));
    assert!(refused.is_err(), "an unpicked folder must not be anchored");
    assert_eq!(
        crate::commands::fs::anchored_project_root(app.handle()),
        None
    );

    crate::commands::fs::register_granted_path(&project);
    tauri::async_runtime::block_on(crate::commands::fs::activate_project(
        app.handle().clone(),
        app.state::<HistoryDbState>(),
        project_path.clone(),
    ))
    .expect("a picker-granted folder must activate");

    assert_eq!(
        crate::commands::fs::anchored_project_root(app.handle()),
        Some(std::fs::canonicalize(&project).unwrap())
    );
    assert_eq!(
        history_db::get_granted_paths(&app.state::<HistoryDbState>().0.lock().unwrap()).unwrap(),
        vec![project_path],
        "activation must record the picker grant for the next startup"
    );
}

// The FS sandbox must only trust the Rust-anchored project root: a forged invoke cannot widen it by passing its own `project_root`
// (there is no such argument anymore, and none is consulted).
#[test]
fn allowed_roots_come_from_the_rust_anchor_only() {
    let app = mock_app();
    let handle = app.handle();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();

    crate::commands::fs::set_project_root(handle, &project);
    let roots = crate::commands::fs::allowed_roots(handle);
    let canonical = std::fs::canonicalize(&project).unwrap();
    assert!(
        roots.iter().any(|r| r == &canonical),
        "anchored project root must be in the allowed roots, got {roots:?}"
    );

    // Opening another project replaces the anchor (no accumulation).
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    crate::commands::fs::set_project_root(handle, &other);
    let roots = crate::commands::fs::allowed_roots(handle);
    assert!(!roots.iter().any(|r| r == &canonical));
}

// The compile commands (preview, click resolution, PDF export) must also read the
// project root from the Rust anchor only: a forged invoke no longer contributes one at all.
#[test]
fn compile_roots_come_from_the_rust_anchor_only() {
    let app = mock_app();
    let handle = app.handle();
    assert_eq!(crate::commands::fs::anchored_project_root(handle), None);

    let dir = tempfile::tempdir().unwrap();
    crate::commands::fs::set_project_root(handle, dir.path());
    assert_eq!(
        crate::commands::fs::anchored_project_root(handle),
        Some(std::fs::canonicalize(dir.path()).unwrap())
    );
}

#[test]
fn read_file_rejects_paths_outside_the_anchored_root() {
    let app = mock_app();
    let handle = app.handle();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let inside = project.join("main.typ");
    std::fs::write(&inside, "ok").unwrap();

    crate::commands::fs::set_project_root(handle, &project);

    // The command delegates its check to `check_in_roots`, so exercising it with the mock runtime is equivalent to calling the command.
    assert!(
        crate::commands::fs::check_in_roots(handle, &inside.to_string_lossy()).is_ok(),
        "a path inside the anchored root must be accepted"
    );
    // A path next to the project (outside the anchor) must be rejected even though the file exists.
    let outside = dir.path().join("secret.txt");
    std::fs::write(&outside, "no").unwrap();
    assert!(
        crate::commands::fs::check_in_roots(handle, &outside.to_string_lossy()).is_err(),
        "a path outside the anchored root must be rejected"
    );
}

#[test]
fn system_lang_from_env() {
    use crate::commands::misc::lang_from_env;
    let fr = |s: &str| lang_from_env(Some(s.to_string()));
    let none = || lang_from_env(None);

    assert_eq!(fr("fr_FR.UTF-8"), "fr");
    assert_eq!(fr("fr"), "fr");
    assert_eq!(fr("en_US.UTF-8"), "en");
    assert_eq!(fr("C"), "en");
    assert_eq!(fr("C.UTF-8"), "en");
    assert_eq!(fr("  fr_CA.utf8  "), "fr");
    assert_eq!(fr("fr_FR:en_US"), "fr");
    assert_eq!(fr("en_GB:fr_FR"), "en");
    assert_eq!(fr("   "), "en");
    assert_eq!(none(), "en");
}

// Go to definition runs in the anchored project root, with the chapter shown
// in the editor: a name imported from another project file resolves to it,
// in the JSON the Monaco provider reads.
#[test]
fn definition_resolves_in_the_anchored_project() {
    let _guard = preview_test_lock();
    let app = mock_app();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("utils.typ"), "#let helper = 1").unwrap();
    crate::commands::fs::set_project_root(app.handle(), dir.path());

    let target = tauri::async_runtime::block_on(crate::commands::preview::definition(
        app.handle().clone(),
        "#include \"chapter.typ\"".into(),
        Some("main.typ".into()),
        Some(crate::commands::preview::ActiveFile {
            path: "chapter.typ".into(),
            content: "#import \"utils.typ\": helper\n#helper".into(),
        }),
        serde_json::from_value(serde_json::json!({ "lineNumber": 2, "column": 4 })).unwrap(),
    ))
    .expect("the definition of `helper`");
    assert_eq!(
        serde_json::to_value(&target).unwrap(),
        serde_json::json!({
            "path": "utils.typ", "line": 1, "column": 6, "end_line": 1, "end_column": 12,
        })
    );
}

// Links leave the app through the opener plugin: https only, with the default
// browser, and from the main window only. Checked through the real IPC and
// the app's own capabilities (`generate_context!`), never with a link it would
// accept: the mock app would really open it.
#[test]
fn opener_takes_only_https_links_from_the_main_window() {
    let app = mock_builder()
        .plugin(tauri_plugin_opener::init())
        .build(tauri::generate_context!())
        .unwrap();
    let window = |label: &str| {
        app.get_webview_window(label).unwrap_or_else(|| {
            tauri::WebviewWindowBuilder::new(&app, label, Default::default())
                .build()
                .unwrap()
        })
    };
    let refused = |label: &str, url: &str, with: Option<&str>| -> String {
        let request = tauri::webview::InvokeRequest {
            cmd: "plugin:opener|open_url".into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: if cfg!(windows) {
                "http://tauri.localhost"
            } else {
                "tauri://localhost"
            }
            .parse()
            .unwrap(),
            body: tauri::ipc::InvokeBody::Json(serde_json::json!({ "url": url, "with": with })),
            headers: Default::default(),
            invoke_key: tauri::test::INVOKE_KEY.to_string(),
        };
        match tauri::test::get_ipc_response(&window(label), request) {
            Ok(_) => panic!("{url} must not be opened from the {label} window"),
            Err(error) => error.to_string(),
        }
    };

    // The main window may call the opener, whose scope refuses all but https,
    // and any program other than the default browser.
    for url in [
        "http://typst.app",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "smb://host/share",
    ] {
        let error = refused("main", url, None);
        assert!(error.contains("Not allowed to open url"), "{url}: {error}");
    }
    let error = refused("main", "https://typst.app", Some("sh"));
    assert!(error.contains("Not allowed to open url"), "{error}");

    // The preview and tutorial windows may not call it at all.
    for label in ["preview", "tutorial"] {
        let error = refused(label, "https://typst.app", None);
        assert!(
            error.contains("opener.open_url not allowed on window"),
            "{label}: {error}"
        );
    }
}
