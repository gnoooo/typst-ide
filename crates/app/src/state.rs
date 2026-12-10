// Tauri-managed state structs shared across command modules

use crate::i18n;
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread;
use tokio::sync::oneshot;
use typst_ide_core::compiler::{
    DiagnosticInfo, PreviewResult, Sources, catch_panic, compile_to_preview_html, warm_up,
};

/// Tauri-managed state for the notes database
pub struct NotesDbState(pub Mutex<rusqlite::Connection>);
pub struct HistoryDbState(pub Mutex<rusqlite::Connection>);

/// The real project root, anchored Rust-side by `activate_project` (after the
/// frontend flushed the previous project and the picker grant was re-checked).
/// The frontend's copy is never trusted: the FS sandbox roots are built from
/// this state, not from invoke arguments.
pub struct ProjectRootState(pub Mutex<Option<std::path::PathBuf>>);

/// PDF export destination, anchored Rust-side by `pick_pdf_path` (native save
/// dialog). `export_pdf` writes only here; a forged `invoke` cannot choose the
/// destination.
pub struct PdfExportPathState(pub Mutex<Option<std::path::PathBuf>>);

/// A single preview compile request sent to the worker.
pub struct CompileRequest {
    pub root: Option<String>,
    /// Project-relative path of the main file (`main.typ` when `None`).
    pub main_path: Option<String>,
    /// Content of the main file.
    pub source: String,
    /// `(path, content)` of the other project file shown in the editor.
    pub active: Option<(String, String)>,
    pub cursor: Option<(u32, u32)>,
    /// Pages the preview shows: rendered right after the compile so the
    /// preview's `preview_pages` call that follows is a cache hit.
    pub prerender: Vec<usize>,
    pub result_tx: oneshot::Sender<Result<PreviewResult, Vec<DiagnosticInfo>>>,
}

/// Diagnostic shown in the preview when Typst panicked during a compile.
pub fn panic_diagnostic(error: &str) -> DiagnosticInfo {
    DiagnosticInfo {
        severity: "error".into(),
        message: i18n::tf("backend.preview.typst_panic", &[("error", error)]),
        hints: vec![],
        path: None,
        line: None,
        column: None,
        end_line: None,
        end_column: None,
    }
}

/// Preview compile scheduler: at most one compile runs at a time, and pending
/// requests are coalesced so only the latest source is compiled.
pub struct CompileState {
    pub request_tx: mpsc::Sender<CompileRequest>,
}

impl CompileState {
    pub fn new() -> Self {
        let (request_tx, request_rx) = mpsc::channel::<CompileRequest>();

        thread::spawn(move || {
            // Font scan + std library + comemo warm-up, off the UI thread and
            // before the first request: the first preview starts warm.
            let _ = catch_panic(warm_up);
            while let Ok(current) = request_rx.recv() {
                // Drain every request that arrived while the previous compile
                // was running; keep the latest and drop the stale ones.
                let mut latest = current;
                while let Ok(req) = request_rx.try_recv() {
                    latest = req;
                }

                // A Typst panic must not kill the worker (nor the app): report
                // it as a diagnostic, the preview state is reset meanwhile.
                let result = catch_panic(|| {
                    let sources = Sources {
                        main_path: latest.main_path.as_deref(),
                        main: &latest.source,
                        active: latest
                            .active
                            .as_ref()
                            .map(|(path, content)| (path.as_str(), content.as_str())),
                    };
                    compile_to_preview_html(
                        latest.root.as_deref(),
                        sources,
                        latest.cursor,
                        &latest.prerender,
                    )
                })
                .unwrap_or_else(|error| Err(vec![panic_diagnostic(&error)]));

                // The latest requester gets the result; older superseded
                // requests are silently dropped (the frontend only cares about
                // the most recent preview).
                let _ = latest.result_tx.send(result);
            }
        });

        Self { request_tx }
    }
}
