/**
 * tests/file-sync.test.js
 *  External-change detection: the poll must stay cheap (size + mtime marker,
 *  hashing done Rust side) and must never flag the IDE's own autosave.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

const project = { name: 'p', path: '/proj', typFile: 'main.typ' };
const PATH = '/proj/main.typ';

let disk;          // { stat, hash } of the file on disk
let editorText;    // editor buffer
let getValue;      // spy on the editor serialization
let saveListeners; // onSaved listeners registered by file-sync
let saveInFlight;
let buttonsGroup;
let conflictGuard; // save guard registered by file-sync into project.js

vi.mock('../src/i18n/index.js', () => ({ t: (k) => k }));
vi.mock('../src/js/modal.js', () => ({ showConfirm: vi.fn(async () => true) }));
vi.mock('../src/js/toast.js', () => ({ showToast: vi.fn() }));
vi.mock('../src/js/editor.js', () => ({
    getEditor: () => ({ getModel: () => ({}), getValue, setValue: vi.fn() }),
}));
vi.mock('../src/js/workspace.js', () => ({
    getActiveFilePath: () => PATH,
    getActivePath: () => 'main.typ',
    getSavedHash: () => null,
    onActiveFileChange: vi.fn(),
}));
vi.mock('../src/js/project.js', () => ({
    discardPendingSave: vi.fn(),
    getCurrentProject: () => project,
    notifyFileWritten: vi.fn(),
    isSaveInFlight: () => saveInFlight,
    notifySaveIndicator: vi.fn(),
    onProjectChange: vi.fn(),
    onSaved: (fn) => saveListeners.push(fn),
    setSaveConflictGuard: (fn) => { conflictGuard = fn; },
    withoutAutosave: (fn) => fn(),
}));

const invoke = vi.fn(async (cmd) => {
    if (cmd === 'file_stat') return disk.stat;
    if (cmd === 'file_hash') return disk.hash;
    return null;
});

function el() {
    return { hidden: true, title: '', addEventListener: vi.fn() };
}

async function load() {
    vi.resetModules();
    buttonsGroup = el();
    const elements = {
        'file-sync-group': buttonsGroup,
        'file-sync-save-btn': el(),
        'file-sync-reload-btn': el(),
    };
    globalThis.window = { __TAURI__: { core: { invoke } }, addEventListener: vi.fn() };
    globalThis.document = { getElementById: (id) => elements[id] ?? null };
    const mod = await import('../src/js/file-sync.js');
    mod.initFileSync();
    await vi.advanceTimersByTimeAsync(0);
    return mod;
}

const hashOf = async (text) => (await import('../src/js/file-hash.js')).hashText(text);

describe('file-sync polling', () => {
    beforeEach(async () => {
        vi.useFakeTimers();
        invoke.mockClear();
        saveListeners = [];
        saveInFlight = false;
        conflictGuard = null;
        editorText = 'hello';
        getValue = vi.fn(() => editorText);
        disk = { stat: '5:1', hash: await hashOf('hello') };
    });
    afterEach(() => { vi.useRealTimers(); });

    it('does not hash anything while the file is unchanged', async () => {
        await load();
        invoke.mockClear();
        getValue.mockClear();
        await vi.advanceTimersByTimeAsync(6000);
        const cmds = invoke.mock.calls.map(([c]) => c);
        expect(cmds.every((c) => c === 'file_stat')).toBe(true);
        expect(getValue).not.toHaveBeenCalled();
    });

    it('never flags the autosave, even while the user keeps typing', async () => {
        await load();
        editorText = 'hello world, still typing';
        disk = { stat: '11:2', hash: await hashOf('hello world') };
        saveListeners.forEach((fn) => fn({ path: PATH, hash: disk.hash }));
        getValue.mockClear();
        await vi.advanceTimersByTimeAsync(2000);
        expect(buttonsGroup.hidden).toBe(true);
        expect(getValue).not.toHaveBeenCalled();
    });

    it('waits for an in-flight autosave before deciding', async () => {
        await load();
        editorText = 'hello again';
        disk = { stat: '11:3', hash: await hashOf('hello wor') };
        saveInFlight = true;
        await vi.advanceTimersByTimeAsync(2000);
        expect(buttonsGroup.hidden).toBe(true);
        // The save completes and reports its hash: still not external.
        saveInFlight = false;
        saveListeners.forEach((fn) => fn({ path: PATH, hash: disk.hash }));
        await vi.advanceTimersByTimeAsync(2000);
        expect(buttonsGroup.hidden).toBe(true);
    });

    it('shows the buttons on an external change', async () => {
        await load();
        disk = { stat: '8:4', hash: await hashOf('external') };
        await vi.advanceTimersByTimeAsync(2000);
        expect(buttonsGroup.hidden).toBe(false);
    });

    it('blocks the autosave of the conflicted file while the buttons are shown', async () => {
        await load();
        disk = { stat: '8:4', hash: await hashOf('external') };
        await vi.advanceTimersByTimeAsync(2000);
        expect(buttonsGroup.hidden).toBe(false);
        expect(conflictGuard(PATH)).toBe(true);
        expect(conflictGuard('/proj/other.typ')).toBe(false);
        // Our own save resolves the conflict: the guard lifts.
        saveListeners.forEach((fn) => fn({ path: PATH, hash: disk.hash }));
        disk = { stat: '9:6', hash: disk.hash };
        await vi.advanceTimersByTimeAsync(2000);
        expect(buttonsGroup.hidden).toBe(true);
        expect(conflictGuard(PATH)).toBe(false);
    });

    it('accepts an external write identical to the editor content', async () => {
        await load();
        editorText = 'same text';
        disk = { stat: '9:5', hash: await hashOf('same text') };
        await vi.advanceTimersByTimeAsync(2000);
        expect(buttonsGroup.hidden).toBe(true);
    });
});
