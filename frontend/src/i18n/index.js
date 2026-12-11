import fr from './fr.json'
import en from './en.json'

const locales = { fr, en }
let currentLang = null

export function t(key, params = {}) {
  let val = locales[currentLang]?.[key]
  if (val === undefined) val = key
  if (params && Object.keys(params).length > 0) {
    Object.entries(params).forEach(([k, v]) => {
      // split/join, not replaceAll: a string replacement would interpret
      // `$&`, `$'`... inside the value (paths and error messages may hold `$`).
      val = val.split(`{${k}}`).join(String(v))
    })
  }
  return val
}

export function getLang() {
  return currentLang
}

/**
 * Tells the Rust side which language the UI resolved, so native dialogs and
 * command error messages (toasts) use the same language as the interface.
 * No-op outside Tauri (plain browser preview, tests).
 * @param {string} lang
 * @returns {Promise<void>}
 */
function notifyBackendLang(lang) {
  if (typeof window === 'undefined' || !window.__TAURI__) return Promise.resolve()
  try {
    return Promise.resolve(window.__TAURI__.core.invoke('set_language', { lang })).catch(() => {})
  } catch (_) {
    return Promise.resolve()
  }
}

const langListeners = []

/** Registers `fn(lang)`, called after the UI language changed (`setLang`). */
export function onLangChange(fn) {
  langListeners.push(fn)
}

export function setLang(lang) {
  if (!locales[lang]) return
  currentLang = lang
  localStorage.setItem('lang', lang)
  document.documentElement.lang = lang
  applyI18n()
  for (const fn of langListeners) {
    try {
      fn(lang)
    } catch (e) {
      console.error('[i18n] language listener failed', e)
    }
  }
  // Fire-and-forget: subsequent backend messages must use the new language.
  notifyBackendLang(lang)
}

function applyI18nToEl(el) {
  const key = el.getAttribute('data-i18n')
  if (key) {
    const translated = t(key)
    if (translated !== key) el.textContent = translated
  }

  const placeholderKey = el.getAttribute('data-i18n-placeholder')
  if (placeholderKey) {
    const translated = t(placeholderKey)
    if (translated !== placeholderKey) el.placeholder = translated
  }

  const titleKey = el.getAttribute('data-i18n-title')
  if (titleKey) {
    const translated = t(titleKey)
    if (translated !== titleKey) {
      el.title = translated
      // Icon-only buttons: the icon ligature text ("terminal", "save") would
      // otherwise be read as their name.
      el.setAttribute('aria-label', translated)
    }
  }
}

export function applyI18n(root = document) {
  root.querySelectorAll('[data-i18n]').forEach(applyI18nToEl)
  root.querySelectorAll('[data-i18n-placeholder]').forEach(applyI18nToEl)
  root.querySelectorAll('[data-i18n-title]').forEach(applyI18nToEl)
}

export async function initI18n() {
  const saved = localStorage.getItem('lang')
  if (saved && locales[saved]) {
    currentLang = saved
  } else {
    // Machine language: prefer the Tauri command (reads the host locale env vars, reliable inside the Flatpak sandbox) over navigator.language,
    // whose behaviour varies under WebKitGTK.
    let sys = null
    if (window.__TAURI__) {
      try { sys = await window.__TAURI__.core.invoke('system_lang') } catch (_) {}
    }
    if (!sys) sys = navigator.language?.startsWith('fr') ? 'fr' : 'en'
    currentLang = locales[sys] ? sys : 'en'
  }
  document.documentElement.lang = currentLang
  // Tell the backend before the UI starts issuing commands, so the first
  // native dialog or error toast is already in the resolved language.
  await notifyBackendLang(currentLang)
  applyI18n()
}
