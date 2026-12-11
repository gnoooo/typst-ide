/**
 * update-check.js
 *  Says when a newer version of Typst IDE is published (GitHub releases):
 *  a toast, and a Help menu entry that opens the release page. Nothing is
 *  downloaded or installed.
 *
 *  Help > Check for updates asks at any time. The check at startup (at most
 *  once a day) is on by default only where no package manager updates the
 *  app (AppImage, Windows, see the backend `update_check_default`), and can
 *  be turned on or off in the Help menu.
 */

import { t } from '../i18n/index.js';
import { showToast } from './toast.js';

/** Backend call, looked up at call time (`withGlobalTauri`). */
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

const AUTO_KEY = 'update-check-auto';
const LAST_KEY = 'update-check-last';
export const CHECK_INTERVAL_MS = 24 * 60 * 60 * 1000;

let _available = null;

/** The newer version found by the last check, if any. */
export function getAvailableUpdate() {
    return _available;
}

/** Whether the startup check is on: the user's choice, else `fallback`. */
export function isAutoCheckEnabled(fallback) {
    const stored = localStorage.getItem(AUTO_KEY);
    return stored === null ? fallback : stored === '1';
}

export function setAutoCheckEnabled(on) {
    localStorage.setItem(AUTO_KEY, on ? '1' : '0');
}

/** Whether the startup check is due (last one more than a day ago). */
export function isCheckDue(now = Date.now()) {
    const stored = localStorage.getItem(LAST_KEY);
    const last = Number(stored);
    return stored === null || !Number.isFinite(last) || now - last >= CHECK_INTERVAL_MS;
}

/** Shows the Help menu entry of the newer version (hidden without one). */
function showMenuEntry() {
    const entry = document.getElementById('menu-update-available');
    const label = document.getElementById('menu-update-available-label');
    if (!entry) return;
    entry.hidden = !_available;
    if (_available && label) label.textContent = t('update.menu_download', { version: _available.version });
}

/**
 * Asks for the latest release. `manual`: also says when the app is up to
 * date or the check failed.
 * @returns {Promise<{version: string, url: string}|null>}
 */
export async function checkForUpdate({ manual = false } = {}) {
    let result;
    try {
        result = await invoke('check_update');
    } catch (e) {
        if (manual) showToast('error', t('update.failed', { error: String(e) }));
        return null;
    }
    localStorage.setItem(LAST_KEY, String(Date.now()));
    _available = result ?? null;
    showMenuEntry();
    if (_available) showToast('info', t('update.available', { version: _available.version }), 8000);
    else if (manual) showToast('success', t('update.up_to_date'));
    return _available;
}

/** Opens the release page of the newer version. */
export function openAvailableUpdate() {
    if (_available?.url) window.__TAURI__?.opener?.openUrl?.(_available.url);
}

/**
 * Wires the Help menu entries and runs the startup check when it is on and
 * due.
 */
export async function initUpdateCheck() {
    let fallback = false;
    try {
        fallback = await invoke('update_check_default');
    } catch { /* off */ }
    const toggle = document.getElementById('update-auto-toggle');
    if (toggle) {
        toggle.checked = isAutoCheckEnabled(fallback);
        toggle.addEventListener('change', () => setAutoCheckEnabled(toggle.checked));
    }
    document.getElementById('menu-check-update')?.addEventListener('click', () => checkForUpdate({ manual: true }));
    document.getElementById('menu-update-available')?.addEventListener('click', openAvailableUpdate);
    showMenuEntry();
    if (isAutoCheckEnabled(fallback) && isCheckDue()) await checkForUpdate();
}
