//! Formatting of the editor content (Format Document, `Shift+Alt+F`).

use crate::i18n;
use typst_ide_core::format::{FormatError, format_source};

/// The editor content formatted by typstyle, with `tab_size` spaces per
/// level (the editor's). Fails with a message to show when the content has
/// syntax errors, which typstyle does not guess around.
#[tauri::command]
pub async fn format_document(source: String, tab_size: usize) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || format_source(&source, tab_size))
        .await
        .map_err(|_| i18n::t("backend.format.failed"))?
        .map_err(|error| match error {
            FormatError::Syntax => i18n::t("backend.format.syntax_error"),
            FormatError::Failed => i18n::t("backend.format.failed"),
        })
}
