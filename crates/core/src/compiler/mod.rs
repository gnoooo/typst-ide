pub mod compile;
pub mod ide;

pub use compile::{
    ClickResult, DEFAULT_MAIN_PATH, DiagnosticInfo, ImageFormat, JumpPos, PNG_DPI, PdfExport,
    PdfExportError, PreviewImage, PreviewResult, RenderedPage, Sources, catch_panic,
    compile_to_images, compile_to_pdf, compile_to_preview_html, create_default_world,
    create_world_with_root, invalidate_preview_file_cache, preview_image, preview_jump,
    preview_pages, reset_preview_state, resolve_click, set_preview_image_base, warm_up,
};
pub use ide::{
    CompletionItem, Completions, DefinitionTarget, HoverInfo, complete_at, definition_at, hover_at,
};

/// Serializes the tests that use the process-global preview state
/// (`PREVIEW_WORLD`, `LAST_DOCUMENT`, the SVG cache): the harness runs tests in
/// parallel, and a test loading its sources would swap the world under another.
#[cfg(test)]
pub(crate) fn preview_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}
