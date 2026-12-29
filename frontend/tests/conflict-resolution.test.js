/**
 * tests/conflict-resolution.test.js
 *  "Reload from disk" and "Save" during an external-change conflict, with the
 *  real project.js, workspace.js and file-sync.js: the autosave held back by
 *  the conflict must not come back later, and the file must show as saved.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

vi.mock('monaco-editor', () => ({
    Uri: { from: (parts) => parts },
    editor: {
        createModel: (value, _lang, uri) => ({ value, uri, getValue() { return this.value; }, dispose() {} }),
        setModelMarkers: () => {},
    },
    MarkerSeverity: {},
}));
vi.mock('../src/i18n/index.js', () => ({ t: (k) => k }));
vi.mock('../src/js/toast.js', () => ({ showToast: vi.fn() }));
vi.mock('../src/js/modal.js', () => ({ showConfirm: async () => true, showPrompt: vi.fn() }));
let editor;
vi.mock('../src/js/editor.js', () => ({ getEditor: () => editor }));

let disk;
let elements;

function element() {
    return { hidden: true, classList: { add() {}, remove() {} }, addEventListener(_type, fn) { this.click = fn; } };
}

async function conflict() {
    vi.resetModules();
    disk = 'v1';
    elements = Object.fromEntries(['file-sync-group', 'file-sync-save-btn', 'file-sync-reload-btn', 'save-indicator'].map((id) => [id, element()]));
    const { hashText } = await import('../src/js/file-hash.js');
    const invoke = async (cmd, args) => {
        if (cmd === 'open_project') return { name: 'p', path: '/proj', typ_file: 'main.typ', content: disk };
        if (cmd === 'read_file') return disk;
        if (cmd === 'file_stat' || cmd === 'file_hash') return hashText(disk);
        if (cmd === 'save_file' && args.path === '/proj/main.typ') { disk = args.content; return hashText(disk); }
        return null;
    };
    globalThis.window = { __TAURI__: { core: { invoke }, path: { appDataDir: async () => '/data' } }, addEventListener: vi.fn() };
    globalThis.document = { getElementById: (id) => elements[id] ?? null };
    globalThis.sessionStorage = { removeItem: vi.fn() };
    globalThis.localStorage = { getItem: () => null };

    const project = await import('../src/js/project.js');
    const ws = await import('../src/js/workspace.js');
    const sync = await import('../src/js/file-sync.js');
    let model = null;
    const type = (v) => {
        model.value = v;
        project.scheduleAutosave(() => model.getValue(), ws.getActivePath());
    };
    editor = { getModel: () => model, setModel: (m) => { model = m; }, getValue: () => model.getValue(), setValue: type };
    ws.initWorkspace(editor);
    sync.initFileSync();
    await project.openProjectFromPath('/proj', ws.resetWorkspace);
    await vi.advanceTimersByTimeAsync(2000);

    disk = 'external';
    await vi.advanceTimersByTimeAsync(2000); // detected by the next poll
    type('local');
    await vi.advanceTimersByTimeAsync(1000); // autosave held back
    expect(elements['file-sync-group'].hidden).toBe(false);
    expect(elements['save-indicator'].textContent).toBe('●');
    expect(disk).toBe('external');
    return { project, ws };
}

describe('resolving an external-change conflict', () => {
    beforeEach(() => { vi.useFakeTimers(); });
    afterEach(() => { vi.useRealTimers(); });

    it('Reload drops the discarded text for good', async () => {
        const { project, ws } = await conflict();
        elements['file-sync-reload-btn'].click();
        await vi.advanceTimersByTimeAsync(0);
        expect(editor.getValue()).toBe('external');
        expect(elements['save-indicator'].textContent).toBe('✓');
        expect(ws.isDirty('main.typ')).toBe(false);

        await vi.advanceTimersByTimeAsync(3000);
        expect(await project.flushPendingSave()).toBe(true); // file switch, window close
        expect(disk).toBe('external');
        expect(elements['file-sync-group'].hidden).toBe(true);
    });

    it('Save leaves nothing pending', async () => {
        const { project, ws } = await conflict();
        elements['file-sync-save-btn'].click();
        await vi.advanceTimersByTimeAsync(0);
        expect(disk).toBe('local');
        expect(elements['save-indicator'].textContent).toBe('✓');
        expect(ws.isDirty('main.typ')).toBe(false);

        disk = 'external again';
        expect(await project.flushPendingSave()).toBe(true);
        expect(disk).toBe('external again');
    });
});
