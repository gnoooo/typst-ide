// Project-wide text search and replace

use typst_ide_core::search::{
    ReplaceResults, ReplaceTarget, SearchResults, replace_in_project as replace, search_project,
};

/// Most hits returned: past that the query is too vague to browse anyway.
const MAX_HITS: usize = 2000;

/// Searches `query` in the files of the open project. Empty without a
/// project. Runs on the blocking pool: a large project takes a moment.
#[tauri::command]
pub async fn search_in_project<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    query: String,
    case_sensitive: bool,
) -> Result<SearchResults, String> {
    let Some(root) = crate::commands::fs::anchored_project_root(&app) else {
        return Ok(SearchResults::default());
    };
    // A panic of the search thread is an error, not "no match".
    tauri::async_runtime::spawn_blocking(move || {
        search_project(&root, &query, case_sensitive, MAX_HITS)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Replaces the matches of `query` by `replacement` in `targets` (files, or
/// single matches) of the open project. Nothing without a project.
#[tauri::command]
pub async fn replace_in_project<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    query: String,
    replacement: String,
    case_sensitive: bool,
    targets: Vec<ReplaceTarget>,
) -> Result<ReplaceResults, String> {
    let Some(root) = crate::commands::fs::anchored_project_root(&app) else {
        return Ok(ReplaceResults::default());
    };
    // A panic of the replace thread may have written some files: say so.
    tauri::async_runtime::spawn_blocking(move || {
        replace(&root, &query, &replacement, case_sensitive, &targets)
    })
    .await
    .map_err(|e| e.to_string())
}
