/**
 * tests/autosave-conflict.test.js
 *  While file-sync shows an external-change conflict, the autosave must keep
 *  the content pending instead of overwriting the external edits.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

vi.mock('../src/i18n/index.js', () => ({ t: (k) => k }));
vi.mock('../src/js/toast.js', () => ({ showToast: vi.fn() }));
vi.mock('../src/js/modal.js', () => ({ showPrompt: vi.fn() }));

const invoke = vi.fn(async (cmd) => {
    if (cmd === 'open_project') return { name: 'p', path: '/proj', typ_file: 'main.typ', content: 'disk' };
    if (cmd === 'save_file') return 'saved-hash';
    return null;
});

async function load() {
    vi.resetModules();
    globalThis.window = {
        __TAURI__: { core: { invoke }, path: { appDataDir: async () => '/data' } },
        addEventListener: vi.fn(),
    };
    globalThis.document = { getElementById: () => null };
    globalThis.sessionStorage = { removeItem: vi.fn() };
    const mod = await import('../src/js/project.js');
    await mod.openProjectFromPath('/proj', vi.fn());
    invoke.mockClear();
    return mod;
}

describe('autosave under an external-change conflict', () => {
    beforeEach(() => { vi.useFakeTimers(); });
    afterEach(() => { vi.useRealTimers(); });

    it('does not write while the conflict guard blocks the file', async () => {
        const mod = await load();
        mod.setSaveConflictGuard((p) => p === '/proj/main.typ');
        mod.scheduleAutosave('typed', 'main.typ');
        await vi.advanceTimersByTimeAsync(800);
        expect(invoke).not.toHaveBeenCalled();
        // The content stays pending: a flush while blocked reports failure.
        expect(await mod.flushPendingSave()).toBe(false);
        expect(invoke).not.toHaveBeenCalled();
    });

    it('says why a flush is refused while the conflict is shown', async () => {
        const mod = await load();
        const { showToast } = await import('../src/js/toast.js');
        showToast.mockClear();
        mod.setSaveConflictGuard((p) => p === '/proj/main.typ');
        mod.scheduleAutosave('typed', 'main.typ');
        await vi.advanceTimersByTimeAsync(800);
        expect(mod.isSaveBlockedByConflict()).toBe(true);
        // The debounced autosave stays silent, only the refused flush warns.
        expect(showToast).not.toHaveBeenCalled();
        expect(await mod.flushPendingSave()).toBe(false);
        expect(showToast).toHaveBeenCalledWith('warning', 'filesync.resolve_first');
    });

    it('writes the pending content once the conflict is resolved', async () => {
        const mod = await load();
        mod.setSaveConflictGuard((p) => p === '/proj/main.typ');
        mod.scheduleAutosave('typed', 'main.typ');
        await vi.advanceTimersByTimeAsync(800);
        mod.setSaveConflictGuard(() => false);
        expect(await mod.flushPendingSave()).toBe(true);
        expect(invoke).toHaveBeenCalledWith('save_file', { path: '/proj/main.typ', content: 'typed' });
    });

    it('does not block a save of another file', async () => {
        const mod = await load();
        mod.setSaveConflictGuard((p) => p === '/proj/other.typ');
        mod.scheduleAutosave('typed', 'main.typ');
        await vi.advanceTimersByTimeAsync(800);
        expect(invoke).toHaveBeenCalledWith('save_file', { path: '/proj/main.typ', content: 'typed' });
    });

    it('a reload from disk does not schedule a save', async () => {
        const mod = await load();
        mod.withoutAutosave(() => mod.scheduleAutosave('from disk', 'main.typ'));
        await vi.advanceTimersByTimeAsync(800);
        expect(invoke).not.toHaveBeenCalled();
        expect(await mod.flushPendingSave()).toBe(true);
    });

    it('writes normally when no guard is registered', async () => {
        const mod = await load();
        mod.scheduleAutosave('typed', 'main.typ');
        await vi.advanceTimersByTimeAsync(800);
        expect(invoke).toHaveBeenCalledWith('save_file', { path: '/proj/main.typ', content: 'typed' });
    });
});
