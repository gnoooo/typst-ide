// Typst Universe package browser

use std::path::PathBuf;

use tauri::Manager;
use typst_ide_core::universe::{
    MAX_AGE, PackageIndex, fetch_index, load_index, local_versions, publish,
};

/// The file where the Typst Universe package index is kept.
pub fn index_cache_file<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("package-index.json"))
}

/// The Typst Universe package index, from the app cache when it is less than
/// a day old (unless `refresh`), else from the network. An older cached copy
/// is returned when the network cannot be reached (`stale`). The completion
/// of imports gets it too.
#[tauri::command]
pub async fn package_index<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    refresh: bool,
) -> Result<PackageIndex, String> {
    let cache = index_cache_file(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let index = load_index(&cache, MAX_AGE, refresh, fetch_index)?;
        publish(&index);
        Ok(index)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Versions of the `@preview` package `name` already on this computer.
#[tauri::command]
pub fn package_local_versions(name: String) -> Vec<String> {
    local_versions(&name)
}
