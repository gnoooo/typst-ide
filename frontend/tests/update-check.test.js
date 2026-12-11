import { describe, it, expect, vi, beforeEach } from 'vitest';
import { JSDOM } from 'jsdom';

const dom = new JSDOM(`<!doctype html><body>
  <button id="menu-check-update"></button>
  <button id="menu-update-available" hidden><span id="menu-update-available-label"></span></button>
  <input type="checkbox" id="update-auto-toggle">
</body>`, { url: 'http://localhost/' });
globalThis.window = dom.window;
globalThis.document = dom.window.document;
globalThis.localStorage = dom.window.localStorage;

vi.mock('../src/i18n/index.js', () => ({ t: (k, p) => (p ? `${k}:${JSON.stringify(p)}` : k) }));
const showToast = vi.fn();
vi.mock('../src/js/toast.js', () => ({ showToast: (...a) => showToast(...a) }));
const invoke = vi.fn();
const openUrl = vi.fn();
dom.window.__TAURI__ = { core: { invoke: (...a) => invoke(...a) }, opener: { openUrl } };

const up = await import('../src/js/update-check.js');
const RELEASE = { version: '1.11.0', url: 'https://github.com/gnoooo/typst-ide/releases/tag/v1.11.0' };

describe('update check', () => {
    beforeEach(() => { localStorage.clear(); invoke.mockReset(); showToast.mockReset(); openUrl.mockReset(); });

    it('is due once a day', () => {
        expect(up.isCheckDue(1000)).toBe(true);
        localStorage.setItem('update-check-last', '1000');
        expect(up.isCheckDue(1000 + up.CHECK_INTERVAL_MS - 1)).toBe(false);
        expect(up.isCheckDue(1000 + up.CHECK_INTERVAL_MS)).toBe(true);
    });

    it('keeps the user choice over the default', () => {
        expect(up.isAutoCheckEnabled(false)).toBe(false);
        expect(up.isAutoCheckEnabled(true)).toBe(true);
        up.setAutoCheckEnabled(false);
        expect(up.isAutoCheckEnabled(true)).toBe(false);
    });

    it('announces a newer version and opens its page from the Help menu', async () => {
        invoke.mockResolvedValue(RELEASE);
        await up.checkForUpdate();
        expect(showToast).toHaveBeenCalledWith('info', 'update.available:{"version":"1.11.0"}', 8000);
        const entry = document.getElementById('menu-update-available');
        expect(entry.hidden).toBe(false);
        expect(document.getElementById('menu-update-available-label').textContent).toBe('update.menu_download:{"version":"1.11.0"}');
        up.openAvailableUpdate();
        expect(openUrl).toHaveBeenCalledWith(RELEASE.url);
    });

    it('says up to date or failed only when asked by hand', async () => {
        invoke.mockResolvedValue(null);
        await up.checkForUpdate();
        expect(showToast).not.toHaveBeenCalled();
        expect(document.getElementById('menu-update-available').hidden).toBe(true);
        await up.checkForUpdate({ manual: true });
        expect(showToast).toHaveBeenCalledWith('success', 'update.up_to_date');
        invoke.mockRejectedValue('offline');
        await up.checkForUpdate();
        expect(showToast).toHaveBeenCalledTimes(1);
        await up.checkForUpdate({ manual: true });
        expect(showToast).toHaveBeenLastCalledWith('error', 'update.failed:{"error":"offline"}');
    });

    const checked = () => invoke.mock.calls.some(([c]) => c === 'check_update');

    it('checks at startup only when on and due', async () => {
        invoke.mockImplementation(async (cmd) => (cmd === 'update_check_default' ? false : null));
        await up.initUpdateCheck();
        expect(checked()).toBe(false);
        expect(document.getElementById('update-auto-toggle').checked).toBe(false);

        invoke.mockClear();
        invoke.mockImplementation(async (cmd) => (cmd === 'update_check_default' ? true : null));
        await up.initUpdateCheck();
        expect(checked()).toBe(true);
        invoke.mockClear();
        await up.initUpdateCheck(); // checked less than a day ago
        expect(checked()).toBe(false);
    });
});
