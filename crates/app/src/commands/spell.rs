// Spell checking of the editor text

use std::sync::Once;

use tauri::Manager;
use typst_ide_core::spell::{self, Lang, Misspelling};

/// File of the words the user added, in the app data directory.
fn personal_words_file<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<std::path::PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("spell-words.txt"))
}

/// Reads the personal words once, before the first check.
fn ensure_personal_words<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    static LOADED: Once = Once::new();
    LOADED.call_once(|| {
        if let Ok(file) = personal_words_file(app) {
            spell::load_personal_words(&file);
        }
    });
}

fn lang(code: &str) -> Result<Lang, String> {
    Lang::parse(code).ok_or_else(|| format!("no dictionary for {code}"))
}

/// The unknown words of the prose of `text` (a Typst source) in `lang`
/// (`fr` or `en`).
#[tauri::command]
pub async fn spell_check<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    lang: String,
    text: String,
) -> Result<Vec<Misspelling>, String> {
    let lang = self::lang(&lang)?;
    tauri::async_runtime::spawn_blocking(move || {
        ensure_personal_words(&app);
        spell::check(lang, &text)
    })
    .await
    .map_err(|e| e.to_string())
}

/// The language of `text` (`fr`, `en`), or nothing when it cannot be told:
/// the "automatic" spelling language.
#[tauri::command]
pub async fn spell_detect(text: String) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        spell::detect(&text).map(|lang| match lang {
            Lang::Fr => "fr".to_owned(),
            Lang::En => "en".to_owned(),
        })
    })
    .await
    .map_err(|e| e.to_string())
}

/// Corrections for `word` in `lang`.
#[tauri::command]
pub async fn spell_suggest<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    lang: String,
    word: String,
) -> Result<Vec<String>, String> {
    let lang = self::lang(&lang)?;
    tauri::async_runtime::spawn_blocking(move || {
        ensure_personal_words(&app);
        spell::suggest(lang, &word)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Adds `word` to the personal word list (every language).
#[tauri::command]
pub async fn spell_add_word<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    word: String,
) -> Result<(), String> {
    let file = personal_words_file(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        ensure_personal_words(&app);
        spell::add_personal_word(&file, &word).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Loads the dictionary of `lang` in the background, so the first check
/// does not wait for it.
#[tauri::command]
pub fn spell_preload<R: tauri::Runtime>(app: tauri::AppHandle<R>, lang: String) {
    if let Some(lang) = Lang::parse(&lang) {
        tauri::async_runtime::spawn_blocking(move || {
            ensure_personal_words(&app);
            spell::preload(lang);
        });
    }
}
