/**
 * tests/close-flush.test.js
 *  The main window's close request must await the pending save before
 *  destroying the window — and still close when the save fails.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

vi.mock('../src/i18n/index.js', () => ({ t: (k) => k }));
vi.mock('../src/js/toast.js', () => ({ showToast: vi.fn() }));
vi.mock('../src/js/modal.js', () => ({ showPrompt: vi.fn() }));

let saveFails;
const events = [];
const invoke = vi.fn(async (cmd) => {
    if (cmd === 'open_project') return { name: 'p', path: '/proj', typ_file: 'main.typ', content: 'disk' };
    if (cmd === 'save_file') {
        events.push('save');
        if (saveFails) throw new Error('disk full');
        return 'saved-hash';
    }
    return null;
});
const win = {
    label: 'main',
    onCloseRequested: vi.fn(),
    destroy: vi.fn(async () => { events.push('destroy'); }),
};

async function load(label = 'main') {
    vi.resetModules();
    events.length = 0;
    win.label = label;
    win.onCloseRequested.mockClear();
    win.destroy.mockClear();
    globalThis.window = {
        __TAURI__: {
            core: { invoke },
            path: { appDataDir: async () => '/data' },
            window: { getCurrentWindow: () => win },
        },
        addEventListener: vi.fn(),
    };
    globalThis.document = { getElementById: () => null };
    globalThis.sessionStorage = { removeItem: vi.fn() };
    const mod = await import('../src/js/project.js');
    await mod.openProjectFromPath('/proj', vi.fn());
    invoke.mockClear();
    events.length = 0; // drop the initial draft write of loadProject
    return mod;
}

describe('window close flush', () => {
    beforeEach(() => { vi.useFakeTimers(); saveFails = false; vi.spyOn(console, 'warn').mockImplementation(() => {}); vi.spyOn(console, 'error').mockImplementation(() => {}); });
    afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); });

    it('saves the pending content, then destroys the window', async () => {
        const mod = await load();
        expect(win.onCloseRequested).toHaveBeenCalledTimes(1);
        mod.scheduleAutosave('last words', 'main.typ');
        const e = { preventDefault: vi.fn() };
        await win.onCloseRequested.mock.calls[0][0](e);
        expect(e.preventDefault).toHaveBeenCalled();
        expect(invoke).toHaveBeenCalledWith('save_file', { path: '/proj/main.typ', content: 'last words' });
        expect(events).toEqual(['save', 'destroy']);
    });

    it('still destroys the window when the save fails', async () => {
        const mod = await load();
        saveFails = true;
        mod.scheduleAutosave('last words', 'main.typ');
        await win.onCloseRequested.mock.calls[0][0]({ preventDefault: vi.fn() });
        expect(events).toEqual(['save', 'destroy']);
        expect(console.warn).toHaveBeenCalled();
    });

    it('does not hook the close of other windows', async () => {
        await load('preview');
        expect(win.onCloseRequested).not.toHaveBeenCalled();
    });
});
