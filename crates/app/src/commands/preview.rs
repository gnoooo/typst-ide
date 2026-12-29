// Preview commands: compile to HTML, invalidate cache, resolve clicks

use crate::commands::project_paths::compile_root;
use crate::i18n;
use crate::state::{CompileRequest, CompileState};
use tauri::Runtime;
use tokio::sync::oneshot;
use typst_ide_core::compiler::{
    ClickResult, Completions, DefinitionTarget, DiagnosticInfo, HoverInfo, JumpPos, PreviewResult,
    RenderedPage, Sources, catch_panic, complete_at, definition_at, hover_at,
    invalidate_preview_file_cache, preview_image, preview_jump as compiler_preview_jump,
    preview_pages as compiler_preview_pages, resolve_click,
};

/// Cursor position as reported by Monaco (1-based line and UTF-16 column).
/// Transmitted by the frontend to enable forward-search (editor → preview sync).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorPos {
    line_number: u32,
    column: u32,
}

/// A project file shown in the editor instead of the main file, with its
/// (possibly unsaved) content. Its path is project-relative: it is resolved
/// inside the compile root like any `#include`, so it cannot widen the sandbox.
#[derive(serde::Deserialize, Clone)]
pub struct ActiveFile {
    pub path: String,
    pub content: String,
}

/// Sources of a compile, from the invoke arguments.
pub fn sources<'a>(
    main_path: &'a Option<String>,
    source: &'a str,
    active: &'a Option<ActiveFile>,
) -> Sources<'a> {
    Sources {
        main_path: main_path.as_deref(),
        main: source,
        active: active
            .as_ref()
            .map(|a| (a.path.as_str(), a.content.as_str())),
    }
}

/// Compiles Typst source code and returns the preview layout (page hashes and
/// sizes, cursor position). The SVG of the pages is fetched afterwards with
/// `preview_pages`, only for the pages a preview shows.
/// At most one compilation runs at a time. Pending requests are coalesced so
/// only the latest source is compiled; older pending requests are dropped.
/// `prerender` lists the pages the caller shows: they are rendered right away.
/// The compile root is the Rust-anchored project root when a project is open,
/// otherwise the app data directory: the invoke arguments are not consulted.
/// `source` is the main file (`main_path`, `main.typ` by default); `active` is
/// the other file shown in the editor, `cursor` is in it when given.
#[tauri::command]
pub async fn render_preview<R: Runtime + 'static>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, CompileState>,
    source: String,
    main_path: Option<String>,
    active: Option<ActiveFile>,
    cursor: Option<CursorPos>,
    prerender: Option<Vec<usize>>,
) -> Result<PreviewResult, Vec<DiagnosticInfo>> {
    let root = Some(compile_root(&app).to_string_lossy().into_owned());
    let cur = cursor.map(|c| (c.line_number, c.column));
    let (tx, rx) = oneshot::channel();
    let request = CompileRequest {
        root,
        main_path,
        source,
        active: active.map(|a| (a.path, a.content)),
        cursor: cur,
        prerender: prerender.unwrap_or_default(),
        result_tx: tx,
    };
    state.request_tx.send(request).map_err(|_| {
        vec![DiagnosticInfo {
            severity: "error".into(),
            message: i18n::t("backend.preview.worker_not_running"),
            hints: vec![],
            path: None,
            line: None,
            column: None,
            end_line: None,
            end_column: None,
        }]
    })?;
    rx.await.map_err(|_| {
        vec![DiagnosticInfo {
            severity: "error".into(),
            message: i18n::t("backend.preview.result_dropped"),
            hints: vec![],
            path: None,
            line: None,
            column: None,
            end_line: None,
            end_column: None,
        }]
    })?
}

/// A page a preview wants to show: its index and the hash it expects there.
#[derive(serde::Deserialize, Debug)]
pub struct PageRequest {
    index: usize,
    hash: String,
}

/// Returns the SVG of the requested pages of the last compiled document
/// (rendered in parallel when not cached). Pages whose hash no longer matches
/// the last compile are skipped: the preview asks again with the new layout.
/// Used by both the embedded preview and the external preview window, which
/// fetches its pages itself instead of receiving them through the main window.
#[tauri::command]
pub async fn preview_pages(pages: Vec<PageRequest>) -> Vec<RenderedPage> {
    let requests: Vec<(usize, String)> = pages.into_iter().map(|p| (p.index, p.hash)).collect();
    tauri::async_runtime::spawn_blocking(move || {
        catch_panic(|| compiler_preview_pages(&requests)).unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

/// Preview position of the editor cursor in the last compiled document,
/// without compiling: the preview follows cursor moves that are not edits
/// (arrows, clicks, search). `None` before the first successful compile, or
/// when it was made for another file than `path` (the file of the cursor).
#[tauri::command]
pub async fn preview_jump(cursor: CursorPos, path: Option<String>) -> Option<JumpPos> {
    tauri::async_runtime::spawn_blocking(move || {
        catch_panic(|| compiler_preview_jump(path.as_deref(), cursor.line_number, cursor.column))
            .ok()
            .flatten()
    })
    .await
    .ok()
    .flatten()
}

/// Invalidates the file cache of the persistent preview world.
/// Call this after saving a file that is imported by the main document so the
/// next preview compilation picks up the changes from disk.
///
/// If `path` is provided, only that file is evicted; otherwise the entire cache
/// is cleared. Selective eviction keeps other imports/packages warm.
///
/// Runs on the blocking thread pool: the preview world mutex may be held by a
/// running compile for seconds, so a synchronous version would freeze the UI
/// (the command would run on the main thread).
#[tauri::command]
pub async fn invalidate_file_cache(path: Option<String>) {
    tauri::async_runtime::spawn_blocking(move || invalidate_preview_file_cache(path.as_deref()))
        .await
        .ok();
}

/// Resolves a click on the rendered preview to a source position (line, column).
///
/// Runs on the blocking thread pool so it never freezes the UI even if
/// the preview world lock is temporarily held by a concurrent compile.
/// Uses the same compile root as `render_preview` so click resolution always
/// targets the document that was actually rendered.
#[tauri::command]
pub async fn resolve_preview_click<R: Runtime + 'static>(
    app: tauri::AppHandle<R>,
    source: String,
    main_path: Option<String>,
    active: Option<ActiveFile>,
    page: usize,
    x: f64,
    y: f64,
) -> Option<ClickResult> {
    let root = Some(compile_root(&app).to_string_lossy().into_owned());
    tauri::async_runtime::spawn_blocking(move || {
        let sources = sources(&main_path, &source, &active);
        catch_panic(|| resolve_click(root.as_deref(), sources, page, x, y))
            .ok()
            .flatten()
    })
    .await
    .ok()?
}

/// Typst completions at the editor cursor (see `typst_ide_core::compiler::ide`).
/// `None` when there is nothing to complete there.
#[tauri::command]
pub async fn complete<R: Runtime + 'static>(
    app: tauri::AppHandle<R>,
    source: String,
    main_path: Option<String>,
    active: Option<ActiveFile>,
    cursor: CursorPos,
    explicit: bool,
    wait: bool,
) -> Option<Completions> {
    let root = Some(compile_root(&app).to_string_lossy().into_owned());
    tauri::async_runtime::spawn_blocking(move || {
        let sources = sources(&main_path, &source, &active);
        catch_panic(|| {
            complete_at(
                root.as_deref(),
                sources,
                cursor.line_number,
                cursor.column,
                explicit,
                wait,
            )
        })
        .ok()
        .flatten()
    })
    .await
    .ok()?
}

/// Typst tooltip (documentation, value, label) at an editor position.
#[tauri::command]
pub async fn hover<R: Runtime + 'static>(
    app: tauri::AppHandle<R>,
    source: String,
    main_path: Option<String>,
    active: Option<ActiveFile>,
    cursor: CursorPos,
) -> Option<HoverInfo> {
    let root = Some(compile_root(&app).to_string_lossy().into_owned());
    tauri::async_runtime::spawn_blocking(move || {
        let sources = sources(&main_path, &source, &active);
        catch_panic(|| hover_at(root.as_deref(), sources, cursor.line_number, cursor.column))
            .ok()
            .flatten()
    })
    .await
    .ok()?
}

/// Where what is at an editor position is defined, for "Go to definition"
/// (`F12`, Ctrl+click). `None` for the standard library and package files.
#[tauri::command]
pub async fn definition<R: Runtime + 'static>(
    app: tauri::AppHandle<R>,
    source: String,
    main_path: Option<String>,
    active: Option<ActiveFile>,
    cursor: CursorPos,
) -> Option<DefinitionTarget> {
    let root = Some(compile_root(&app).to_string_lossy().into_owned());
    tauri::async_runtime::spawn_blocking(move || {
        let sources = sources(&main_path, &source, &active);
        catch_panic(|| definition_at(root.as_deref(), sources, cursor.line_number, cursor.column))
            .ok()
            .flatten()
    })
    .await
    .ok()?
}

/// URI scheme serving the images of rendered preview pages (see
/// `set_preview_image_base` in the core crate).
pub const IMAGE_SCHEME: &str = "typst-img";

/// URL prefix of preview images, as the webview spells the custom scheme.
#[cfg(any(windows, target_os = "android"))]
pub const IMAGE_URL_BASE: &str = "http://typst-img.localhost/";
#[cfg(not(any(windows, target_os = "android")))]
pub const IMAGE_URL_BASE: &str = "typst-img://localhost/";

/// Serves `typst-img://localhost/<hash>`: an image of a rendered preview page.
/// URLs are content hashes, so responses are cacheable forever.
pub fn serve_preview_image<R: Runtime>(
    _ctx: tauri::UriSchemeContext<'_, R>,
    request: tauri::http::Request<Vec<u8>>,
    responder: tauri::UriSchemeResponder,
) {
    let hash = request.uri().path().trim_start_matches('/').to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::http::{Response, StatusCode, header};
        let response = match preview_image(&hash) {
            Some(image) => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, image.mime)
                .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
                .body(image.data.as_ref().clone()),
            None => Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Vec::new()),
        };
        responder.respond(response.unwrap_or_else(|_| Response::new(Vec::new())));
    });
}
