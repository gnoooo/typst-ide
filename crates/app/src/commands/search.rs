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
) -> SearchResults {
    let Some(root) = crate::commands::fs::anchored_project_root(&app) else {
        return SearchResults::default();
    };
    tauri::async_runtime::spawn_blocking(move || {
        search_project(&root, &query, case_sensitive, MAX_HITS)
    })
    .await
    .unwrap_or_default()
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
) -> ReplaceResults {
    let Some(root) = crate::commands::fs::anchored_project_root(&app) else {
        return ReplaceResults::default();
    };
    tauri::async_runtime::spawn_blocking(move || {
        replace(&root, &query, &replacement, case_sensitive, &targets)
    })
    .await
    .unwrap_or_default()
}
