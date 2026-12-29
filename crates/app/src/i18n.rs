//! Backend internationalisation.
//!
//! The Rust side must speak the same language as the UI: command errors are
//! shown in toasts, and native dialogs (rfd) are drawn by the OS on top of the
//! webview. The frontend JSON files are therefore the single source of truth:
//! they are embedded at compile time and parsed once into hash maps.
//!
//! The UI tells the backend which language it resolved through the
//! `set_language` command (`initI18n` / `setLang` in
//! `frontend/src/i18n/index.js`). Until then, the host locale is used with the
//! same precedence as `commands::misc::system_lang` (LANGUAGE > LC_ALL >
//! LC_MESSAGES > LANG, French when the value starts with "fr", English
//! otherwise).

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// Embedded copies of the frontend translation files: one source of truth for
/// both sides of the IPC boundary.
const EN: &str = include_str!("../../../frontend/src/i18n/en.json");
const FR: &str = include_str!("../../../frontend/src/i18n/fr.json");

const LANG_EN: u8 = 0;
const LANG_FR: u8 = 1;
/// Sentinel used until the language is resolved (host locale or the UI).
const LANG_UNSET: u8 = u8::MAX;

/// Current UI language. 0 = English, 1 = French.
static LANG: AtomicU8 = AtomicU8::new(LANG_UNSET);

/// Parses one embedded locale. Fail soft: a broken file yields an empty map,
/// so [`t`] falls back to the key instead of crashing the application. The
/// `OnceLock` guarantees the parse (and the stderr report) happens once.
fn translations(lang: &str) -> &'static HashMap<String, String> {
    static EN_MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    static FR_MAP: OnceLock<HashMap<String, String>> = OnceLock::new();

    if lang == "fr" {
        FR_MAP.get_or_init(|| parse(FR, "fr"))
    } else {
        EN_MAP.get_or_init(|| parse(EN, "en"))
    }
}

fn parse(raw: &str, locale: &str) -> HashMap<String, String> {
    match serde_json::from_str(raw) {
        Ok(map) => map,
        Err(error) => {
            eprintln!("i18n: cannot parse the embedded {locale} translations: {error}");
            HashMap::new()
        }
    }
}

/// The current UI language, as `"en"` or `"fr"`.
///
/// The first call resolves the host locale, unless the UI already called
/// [`set_lang`] (or the `set_language` command) before.
pub fn lang() -> &'static str {
    let mut current = LANG.load(Ordering::Relaxed);
    if current == LANG_UNSET {
        let detected = if system_lang() == "fr" {
            LANG_FR
        } else {
            LANG_EN
        };
        current =
            match LANG.compare_exchange(LANG_UNSET, detected, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => detected,
                // A concurrent `set_lang` won: keep the UI's choice.
                Err(actual) => actual,
            };
    }
    if current == LANG_FR { "fr" } else { "en" }
}

/// Switches the language used by [`t`] / [`tf`]. Unknown values are ignored so
/// a buggy or forged invoke cannot leave the backend without a language.
pub fn set_lang(lang: &str) {
    match lang {
        "en" => LANG.store(LANG_EN, Ordering::Relaxed),
        "fr" => LANG.store(LANG_FR, Ordering::Relaxed),
        _ => {}
    }
}

/// Translates `key` in the current language. An unknown key is returned as-is
/// (same fallback as the frontend `t()`), which keeps missing translations
/// visible instead of showing an empty message.
pub fn t(key: &str) -> String {
    translations(lang())
        .get(key)
        .cloned()
        .unwrap_or_else(|| key.to_string())
}

/// Translates `key` and replaces every `{name}` placeholder with the matching
/// argument, exactly like the frontend `t(key, params)` helper (`replaceAll`).
pub fn tf(key: &str, args: &[(&str, &str)]) -> String {
    let mut value = t(key);
    for (name, replacement) in args {
        value = value.replace(&format!("{{{name}}}"), replacement);
    }
    value
}

/// Tauri command called by the frontend once it has resolved the UI language
/// (saved preference, `system_lang` or `navigator.language`).
#[tauri::command]
pub fn set_language(lang: String) {
    set_lang(&lang);
}

/// Returns `"fr"` if the system locale is French, `"en"` otherwise.
/// Reads the locale env vars (LANGUAGE > LC_ALL > LC_MESSAGES > LANG).
/// LANGUAGE comes first because gettext gives it priority over LC_* for UI text.
pub fn system_lang() -> &'static str {
    lang_from_env(
        std::env::var("LANGUAGE")
            .ok()
            .filter(|v| !v.trim().is_empty() && v.trim() != "C")
            .or_else(|| {
                ["LC_ALL", "LC_MESSAGES", "LANG"]
                    .into_iter()
                    .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
            }),
    )
}

/// Maps a raw locale value to `"fr"` or `"en"`.
pub fn lang_from_env(val: Option<String>) -> &'static str {
    match val.as_deref().map(str::trim) {
        Some(v) if v.starts_with("fr") => "fr",
        _ => "en",
    }
}

/// Every key the backend uses. The test module asserts that each one exists in
/// both embedded locales, so a missing translation fails `cargo test` instead
/// of silently showing the key in a toast.
#[allow(dead_code)] // only read by the unit tests, but kept greppable in normal builds
pub const USED_KEYS: &[&str] = &[
    // app (native startup dialogs / window titles)
    "backend.app.title",
    "backend.app.notes_db_label",
    "backend.app.history_db_label",
    "backend.app.db_path_invalid",
    "backend.app.db_init_failed",
    "backend.app.migration_failed",
    // fs
    "backend.fs.dir_not_allowed",
    "backend.fs.empty_path",
    "backend.fs.parent_dir_component",
    "backend.fs.outside_roots",
    "backend.fs.path_not_utf8",
    "backend.fs.invalid_name",
    "backend.fs.name_separators",
    "backend.fs.name_forbidden_char",
    "backend.fs.not_a_directory",
    "backend.fs.invalid_folder_name",
    "backend.fs.copy_failed",
    "backend.fs.replace_failed",
    "backend.fs.read_failed",
    "backend.fs.copy_into_itself",
    "backend.fs.unsupported_os",
    "backend.fs.invalid_data_url",
    "backend.fs.missing_base64",
    "backend.fs.missing_image_ext",
    "backend.fs.invalid_base64",
    "backend.fs.no_unique_image_name",
    "backend.fs.rename_exists",
    // project
    "backend.project.no_typ_file",
    "backend.project.typ_file_missing",
    "backend.project.exists",
    // formatting
    "backend.format.syntax_error",
    "backend.format.failed",
    // native dialogs (titles and file-filter labels)
    "backend.dialog.select_folder",
    "backend.dialog.select_files",
    "backend.dialog.import_files",
    "backend.dialog.import_folder",
    "backend.dialog.choose_image",
    "backend.dialog.replace_file",
    "backend.dialog.images_filter",
    "backend.dialog.pdf_filter",
    "backend.dialog.no_file_selected",
    "backend.dialog.no_image_selected",
    "backend.dialog.no_folder_selected",
    // export
    "backend.export.save_pdf_title",
    "backend.export.state_poisoned",
    "backend.export.no_destination",
    "backend.export.pdf_bad_pages",
    "backend.export.pdf_no_pages",
    "backend.export.pdf_tagged_pages",
    "backend.export.save_images_title",
    "backend.export.images_overwrite",
    "backend.export.images_stale",
    "backend.export.images_continue",
    "backend.export.images_more",
    // config
    "backend.config.export_title",
    "backend.config.import_title",
    "backend.config.filter",
    // templates
    "backend.templates.empty_name",
    "backend.templates.invalid_name",
    "backend.templates.invalid_chars",
    "backend.templates.already_exists",
    "backend.templates.not_found",
    "backend.templates.empty_destination",
    "backend.templates.folder_exists_in_project",
    "backend.templates.invalid_base64",
    "backend.templates.unknown_encoding",
    "backend.templates.invalid_path",
    "backend.templates.source_not_found",
    "backend.templates.source_not_allowed",
    "backend.templates.invalid_path_name",
    // themes
    "backend.themes.invalid_name",
    "backend.themes.must_be_json",
    "backend.themes.not_a_theme_file",
    "backend.themes.too_large",
    "backend.themes.invalid_json",
    "backend.themes.unknown_format",
    "backend.themes.unsupported_version",
    // notes / history
    "backend.notes.not_found",
    "backend.history.not_found",
    "backend.history.path_exists",
    // preview
    "backend.preview.worker_not_running",
    "backend.preview.result_dropped",
    "backend.preview.typst_panic",
    "backend.preview.window_title",
    // portal
    "backend.portal.open_failed",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    /// The language is a process-global: tests that change it must not overlap.
    static LANG_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Serialises a test and restores the previous language when it ends, even
    /// on panic (the lock is recovered from poisoning).
    struct LangGuard {
        previous: &'static str,
    }

    impl LangGuard {
        fn new() -> (MutexGuard<'static, ()>, Self) {
            let guard = LANG_TEST_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let previous = lang();
            (guard, Self { previous })
        }
    }

    impl Drop for LangGuard {
        fn drop(&mut self) {
            set_lang(self.previous);
        }
    }

    #[test]
    fn t_returns_the_value_of_the_current_language() {
        let (_lock, _restore) = LangGuard::new();

        set_lang("en");
        assert_eq!(t("backend.fs.empty_path"), "Empty path");
        assert_eq!(t("backend.app.title"), "Typst IDE");

        set_lang("fr");
        assert_eq!(t("backend.fs.empty_path"), "Chemin vide");
        assert_eq!(
            t("backend.project.no_typ_file"),
            "Aucun fichier .typ trouvé dans ce dossier."
        );
    }

    #[test]
    fn unknown_key_falls_back_to_the_key() {
        let (_lock, _restore) = LangGuard::new();

        set_lang("en");
        assert_eq!(t("backend.does.not.exist"), "backend.does.not.exist");
        set_lang("fr");
        assert_eq!(t("backend.does.not.exist"), "backend.does.not.exist");
    }

    #[test]
    fn tf_replaces_every_placeholder() {
        let (_lock, _restore) = LangGuard::new();

        set_lang("en");
        assert_eq!(
            tf("backend.fs.outside_roots", &[("path", "/tmp/outside.typ")]),
            "Path '/tmp/outside.typ' is outside the allowed roots"
        );
        assert_eq!(
            tf(
                "backend.fs.copy_failed",
                &[("name", "logo.png"), ("error", "disk full")]
            ),
            "Could not copy logo.png: disk full"
        );

        set_lang("fr");
        assert_eq!(
            tf("backend.fs.rename_exists", &[("path", "/tmp/x.typ")]),
            "Impossible de renommer : « /tmp/x.typ » existe déjà."
        );
    }

    #[test]
    fn set_lang_ignores_unknown_values() {
        let (_lock, _restore) = LangGuard::new();

        set_lang("fr");
        set_lang("de");
        set_lang("");
        assert_eq!(lang(), "fr");

        set_lang("en");
        assert_eq!(lang(), "en");
    }

    #[test]
    fn used_keys_exist_in_both_locales() {
        let en = translations("en");
        let fr = translations("fr");
        assert!(!en.is_empty(), "the embedded en.json must parse");
        assert!(!fr.is_empty(), "the embedded fr.json must parse");

        for key in USED_KEYS {
            assert!(
                en.contains_key(*key),
                "missing English translation for backend key {key}"
            );
            assert!(
                fr.contains_key(*key),
                "missing French translation for backend key {key}"
            );
        }
    }

    #[test]
    fn every_backend_key_is_declared_in_used_keys() {
        for key in translations("en")
            .keys()
            .filter(|k| k.starts_with("backend."))
        {
            assert!(
                USED_KEYS.contains(&key.as_str()),
                "{key} is translated but missing from i18n::USED_KEYS"
            );
        }
    }
}
