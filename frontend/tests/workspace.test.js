/**
 * tests/workspace.test.js
 *  Multi-file editing: the autosave writes the file the content was typed in,
 *  switching files never loses or misplaces content, and the compile always
 *  targets the main file with the active file's unsaved content.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

// ## Minimal Monaco: models with content, an editor showing one of them ####
class FakeModel {
    constructor(value, uri) { this.value = value; this.uri = uri; this.disposed = false; this.markers = []; }
    getValue() { return this.value; }
    getValueLength() { return this.value.length; }
    setValue(v) { this.value = v; }
    dispose() { this.disposed = true; }
    getFullModelRange() { return { all: true }; }
    pushStackElement() { this.stack = (this.stack ?? 0) + 1; }
    pushEditOperations(_sel, [{ text }]) { this.value = text; this.onChange?.(); return null; }
}
vi.mock('monaco-editor', () => ({
    Uri: { from: (parts) => parts },
    editor: {
        createModel: (value, _lang, uri) => new FakeModel(value, uri),
        setModelMarkers: (model, _owner, markers) => { model.markers = markers; },
    },
    MarkerSeverity: { Error: 8, Warning: 4 },
}));
vi.mock('../src/i18n/index.js', () => ({ t: (k) => k }));
vi.mock('../src/js/toast.js', () => ({ showToast: vi.fn() }));

const invoke = vi.fn();
globalThis.window = {
    __TAURI__: { core: { invoke }, path: { appDataDir: async () => '/data' } },
    addEventListener: vi.fn(),
};
globalThis.document = { getElementById: () => null };
globalThis.sessionStorage = { removeItem: vi.fn() };
const storage = new Map();
globalThis.localStorage = {
    getItem: (k) => storage.get(k) ?? null,
    setItem: (k, v) => storage.set(k, String(v)),
    removeItem: (k) => storage.delete(k),
};

/** Files on disk of the test project (relative path → content). */
let disk;

function fakeEditor() {
    let model = new FakeModel('draft', 'draft');
    const listeners = [];
    return {
        getModel: () => model,
        setModel: (m) => { model = m; m.onChange = () => { if (model === m) listeners.forEach(fn => fn()); }; },
        getValue: () => model.getValue(),
        setValue: (v) => { model.setValue(v); listeners.forEach(fn => fn()); },
        /** Simulates typing: changes the shown model and fires the content event. */
        type: (v) => { model.setValue(v); listeners.forEach(fn => fn()); },
        onDidChangeModelContent: (fn) => listeners.push(fn),
        saveViewState: () => ({ for: model }),
        restoreViewState: vi.fn(),
        setPosition: vi.fn(),
        revealPositionInCenter: vi.fn(),
        focus: vi.fn(),
    };
}

/** Fresh project.js + workspace.js with an open project `/proj` (main.typ). */
async function setup({ keepStorage = false } = {}) {
    vi.resetModules();
    if (!keepStorage) storage.clear();
    disk = { 'main.typ': '#include "chapters/intro.typ"', 'chapters/intro.typ': 'Intro' };
    invoke.mockReset();
    invoke.mockImplementation(async (cmd, args) => {
        if (cmd === 'open_folder_dialog') return '/proj';
        if (cmd === 'open_project') return { name: 'proj', path: '/proj', typ_file: 'main.typ', content: disk['main.typ'] };
        if (cmd === 'read_file') {
            const rel = args.path.replace('/proj/', '');
            if (!(rel in disk)) throw new Error('No such file');
            return disk[rel];
        }
        if (cmd === 'save_file') {
            disk[args.path.replace('/proj/', '')] = args.content;
            return 'hash';
        }
        return undefined;
    });
    const project = await import('../src/js/project.js');
    const ws = await import('../src/js/workspace.js');
    const editor = fakeEditor();
    ws.initWorkspace(editor);
    // Same wiring as main.js: the file is captured with its model.
    editor.onDidChangeModelContent(() => {
        const model = editor.getModel();
        project.scheduleAutosave(() => model.getValue(), ws.getActivePath());
    });
    await project.openProject(ws.resetWorkspace);
    invoke.mockClear();
    return { project, ws, editor };
}

const saves = () => invoke.mock.calls.filter(([c]) => c === 'save_file').map(([, a]) => a);

describe('workspace', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('opens a project on its main file', async () => {
        const { ws, editor } = await setup();
        expect(ws.getActivePath()).toBe('main.typ');
        expect(ws.isMainActive()).toBe(true);
        expect(editor.getValue()).toBe(disk['main.typ']);
        expect(ws.getCompileSources()).toEqual({ source: disk['main.typ'], mainPath: 'main.typ', active: null });
    });

    it('autosaves the file shown in the editor, not the main file', async () => {
        const { ws, editor } = await setup();
        expect(await ws.openFile('chapters/intro.typ')).toBe(true);
        editor.type('Intro edited');
        await vi.advanceTimersByTimeAsync(800);
        expect(saves()).toEqual([{ path: '/proj/chapters/intro.typ', content: 'Intro edited' }]);
        expect(disk['main.typ']).toBe('#include "chapters/intro.typ"');
    });

    it('writes the pending content to its own file before switching', async () => {
        const { ws, editor } = await setup();
        editor.type('main typed');
        // Switch before the 800 ms debounce: the main file is written first.
        expect(await ws.openFile('chapters/intro.typ')).toBe(true);
        expect(saves()).toEqual([{ path: '/proj/main.typ', content: 'main typed' }]);
        expect(editor.getValue()).toBe('Intro');
        await vi.advanceTimersByTimeAsync(2000);
        expect(saves()).toHaveLength(1); // nothing written into intro.typ
    });

    it('refuses to switch when the pending save fails, keeping the content', async () => {
        const { ws, editor } = await setup();
        editor.type('precious text');
        const base = invoke.getMockImplementation();
        invoke.mockImplementation(async (cmd, args) => {
            if (cmd === 'save_file') throw new Error('disk full');
            return base(cmd, args);
        });
        expect(await ws.openFile('chapters/intro.typ')).toBe(false);
        expect(ws.getActivePath()).toBe('main.typ');
        expect(editor.getValue()).toBe('precious text');
        // Once the disk works again, the content still reaches main.typ.
        invoke.mockImplementation(base);
        expect(await ws.openFile('chapters/intro.typ')).toBe(true);
        expect(disk['main.typ']).toBe('precious text');
    });

    it('compiles the main file with the unsaved content of the active file', async () => {
        const { ws, editor } = await setup();
        await ws.openFile('chapters/intro.typ');
        editor.type('Intro not saved yet');
        expect(ws.getCompileSources()).toEqual({
            source: '#include "chapters/intro.typ"',
            mainPath: 'main.typ',
            active: { path: 'chapters/intro.typ', content: 'Intro not saved yet' },
        });
    });

    it('keeps each file model (undo history, view state) across switches', async () => {
        const { ws, editor } = await setup();
        const mainModel = editor.getModel();
        await ws.openFile('chapters/intro.typ');
        const introModel = editor.getModel();
        await ws.openFile('main.typ');
        expect(editor.getModel()).toBe(mainModel);
        expect(editor.restoreViewState).toHaveBeenCalled();
        await ws.openFile('/chapters/intro.typ'); // root-absolute spelling
        expect(editor.getModel()).toBe(introModel);
        expect(invoke.mock.calls.filter(([c]) => c === 'read_file')).toHaveLength(1);
    });

    it('does not switch to a file that cannot be read', async () => {
        const { ws } = await setup();
        expect(await ws.openFile('missing.typ')).toBe(false);
        expect(ws.getActivePath()).toBe('main.typ');
    });

    it('a slower switch never overrides a newer one', async () => {
        const { ws, editor } = await setup();
        disk['a.typ'] = 'A';
        disk['b.typ'] = 'B';
        const first = ws.openFile('a.typ');
        const second = ws.openFile('b.typ');
        await Promise.all([first, second]);
        expect(ws.getActivePath()).toBe('b.typ');
        expect(editor.getValue()).toBe('B');
    });

    it('puts diagnostics on the model of their file', async () => {
        const { ws, editor } = await setup();
        await ws.openFile('chapters/intro.typ');
        const intro = editor.getModel();
        ws.setDiagnostics([
            { severity: 'error', message: 'boom', path: 'chapters/intro.typ', line: 4, column: 2 },
            { severity: 'error', message: 'no position', path: null, line: null, column: null },
        ]);
        expect(intro.markers).toHaveLength(1);
        expect(intro.markers[0]).toMatchObject({ message: 'boom', startLineNumber: 4 });
        expect([...ws.getErrorPaths()].sort()).toEqual(['chapters/intro.typ', 'main.typ']);
        expect(ws.diagnosticsFor('main.typ')).toHaveLength(1);
    });

    it('clicks in the preview open the clicked file', async () => {
        const { ws, editor } = await setup();
        await ws.revealSourcePosition({ path: 'chapters/intro.typ', line: 1, column: 3 });
        expect(ws.getActivePath()).toBe('chapters/intro.typ');
        expect(editor.setPosition).toHaveBeenCalledWith({ lineNumber: 1, column: 3 });
    });

    it('follows renames and drops deleted files with their pending save', async () => {
        const { ws, editor } = await setup();
        await ws.openFile('chapters/intro.typ');
        ws.renameOpenFiles({ chapters: 'parts', 'chapters/intro.typ': 'parts/intro.typ' });
        expect(ws.getActivePath()).toBe('parts/intro.typ');
        editor.type('typed then deleted');
        ws.closeDeletedFiles('parts');
        expect(ws.getActivePath()).toBe('main.typ');
        await vi.advanceTimersByTimeAsync(2000);
        expect(saves()).toEqual([]); // the deleted file is not recreated
    });

    it('spells inserted paths from the active file', async () => {
        const { ws } = await setup();
        expect(ws.pathFromActiveFile('images/a.png')).toBe('images/a.png');
        await ws.openFile('chapters/intro.typ');
        expect(ws.pathFromActiveFile('images/a.png')).toBe('/images/a.png');
    });
});

describe('preview target', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('previews the main file by default, the open file alone on request', async () => {
        const { ws, editor } = await setup();
        await ws.openFile('chapters/intro.typ');
        editor.type('Intro typed');
        expect(ws.getPreviewPath()).toBe('main.typ');

        const targets = [];
        ws.onPreviewTargetChange((p) => targets.push(p));
        ws.setPreviewFollowsActive(true);
        expect(targets).toEqual(['chapters/intro.typ']);
        expect(ws.getPreviewPath()).toBe('chapters/intro.typ');
        expect(ws.getCompileSources()).toEqual({ source: 'Intro typed', mainPath: 'chapters/intro.typ', active: null });
        expect(ws.getPreviewLength()).toBe('Intro typed'.length);
        // The PDF export still compiles the main file.
        expect(ws.getExportSources()).toEqual({
            source: '#include "chapters/intro.typ"',
            mainPath: 'main.typ',
            active: { path: 'chapters/intro.typ', content: 'Intro typed' },
        });

        // Back on the main file, the preview compiles it as usual.
        await ws.openFile('main.typ');
        expect(ws.getCompileSources()).toEqual({ source: '#include "chapters/intro.typ"', mainPath: 'main.typ', active: null });
    });

    it('puts diagnostics without a file on the previewed file', async () => {
        const { ws } = await setup();
        await ws.openFile('chapters/intro.typ');
        ws.setPreviewFollowsActive(true);
        ws.setDiagnostics([{ severity: 'error', message: 'no position', path: null }]);
        expect([...ws.getErrorPaths()]).toEqual(['chapters/intro.typ']);
    });

    it('is remembered per project', async () => {
        const first = await setup();
        first.ws.setPreviewFollowsActive(true);
        const { ws } = await setup({ keepStorage: true });
        expect(ws.isPreviewFollowingActive()).toBe(true);
        ws.setPreviewFollowsActive(false);
        const again = await setup({ keepStorage: true });
        expect(again.ws.isPreviewFollowingActive()).toBe(false);
    });
});

describe('autosave', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('content typed while a save is in flight is still written', async () => {
        const { project } = await setup();
        let release;
        const base = invoke.getMockImplementation();
        invoke.mockImplementation((cmd, args) => {
            if (cmd === 'save_file' && args.content === 'v1') {
                return new Promise((resolve) => { release = () => resolve(base(cmd, args)); });
            }
            return base(cmd, args);
        });
        project.scheduleAutosave(() => 'v1', 'main.typ');
        await vi.advanceTimersByTimeAsync(800); // v1 in flight
        project.scheduleAutosave(() => 'v2', 'main.typ');
        release();
        await vi.advanceTimersByTimeAsync(800);
        expect(disk['main.typ']).toBe('v2');
    });
});

describe('applyDiskContent (project-wide replace)', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('puts the new disk content in the open file as an undoable edit, without autosave', async () => {
        const { ws, editor } = await setup();
        disk['main.typ'] = 'replaced';
        ws.applyDiskContent('main.typ', 'replaced');
        expect(editor.getValue()).toBe('replaced');
        expect(editor.getModel().stack).toBe(2);
        expect(ws.isDirty('main.typ')).toBe(false);
        await vi.advanceTimersByTimeAsync(2000);
        expect(saves()).toEqual([]);
        expect(ws.getOpenPaths()).toEqual(['main.typ']);
    });

    it('reports the write so it is not taken for an external change', async () => {
        const { project, ws } = await setup();
        const seen = [];
        project.onSaved((e) => seen.push(e));
        ws.applyDiskContent('main.typ', 'replaced');
        const { hashText } = await import('../src/js/file-hash.js');
        expect(seen).toEqual([{ path: '/proj/main.typ', hash: hashText('replaced') }]);
    });

    it('ignores files that are not open', async () => {
        const { ws, editor } = await setup();
        ws.applyDiskContent('chapters/intro.typ', 'x');
        expect(editor.getValue()).toBe(disk['main.typ']);
        expect(ws.getOpenPaths()).toEqual(['main.typ']);
    });
});

describe('rename while typing', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('content typed during a rename is written to the new path, not the old one', async () => {
        const { project, ws, editor } = await setup();
        expect(await ws.openFile('chapters/intro.typ')).toBe(true);
        let finishRename;
        const renamed = project.withAutosaveHeld(async () => {
            await new Promise((resolve) => { finishRename = resolve; });
            // The rename reached the disk.
            disk['chapters/start.typ'] = disk['chapters/intro.typ'];
            delete disk['chapters/intro.typ'];
            ws.renameOpenFiles({ 'chapters/intro.typ': 'chapters/start.typ' });
        });
        editor.type('typed during the rename');
        await vi.advanceTimersByTimeAsync(2000); // debounce ends while held
        expect(saves()).toEqual([]);
        finishRename();
        await renamed;
        await vi.advanceTimersByTimeAsync(0);
        expect(saves()).toEqual([{ path: '/proj/chapters/start.typ', content: 'typed during the rename' }]);
        expect('chapters/intro.typ' in disk).toBe(false);
    });

    it('retargets a pending save inside a renamed folder', async () => {
        const { project, ws, editor } = await setup();
        expect(await ws.openFile('chapters/intro.typ')).toBe(true);
        editor.type('pending');
        ws.renameOpenFiles({ chapters: 'parts', 'chapters/intro.typ': 'parts/intro.typ' });
        expect(await project.flushPendingSave()).toBe(true);
        expect(saves()).toEqual([{ path: '/proj/parts/intro.typ', content: 'pending' }]);
    });
});

describe('a new file with the old name of a renamed one', () => {
    it('gets its own model URI, both URIs lead to their file', async () => {
        const { ws, editor } = await setup();
        await ws.openFile('chapters/intro.typ');
        const renamedUri = editor.getModel().uri;
        disk['chapters/start.typ'] = disk['chapters/intro.typ'];
        disk['chapters/intro.typ'] = 'New intro';
        ws.renameOpenFiles({ 'chapters/intro.typ': 'chapters/start.typ' });

        // Monaco throws when a model with the same URI exists.
        expect(ws.fileUri('chapters/intro.typ')).not.toEqual(renamedUri);
        expect(await ws.openFile('chapters/intro.typ')).toBe(true);
        expect(editor.getValue()).toBe('New intro');
        const newUri = editor.getModel().uri;
        expect(ws.fileUri('chapters/intro.typ')).toBe(newUri);
        expect(ws.fileUri('chapters/start.typ')).toBe(renamedUri);
        expect(ws.pathOfUri(newUri)).toBe('chapters/intro.typ');
        expect(ws.pathOfUri(renamedUri)).toBe('chapters/start.typ');
    });
});

describe('definition targets', () => {
    it('gives each project file a model URI, and the URI back its path', async () => {
        const { ws, editor } = await setup();
        // The URI of the main file is the one of its model in the editor.
        expect(ws.fileUri('main.typ')).toEqual(editor.getModel().uri);
        expect(ws.pathOfUri(ws.fileUri('./chapters/intro.typ'))).toBe('chapters/intro.typ');
        expect(ws.pathOfUri({ scheme: 'file', path: '/proj/main.typ' })).toBeNull();
        expect(ws.pathOfUri(null)).toBeNull();

        // A URI of the previous project is not taken for one of this project.
        const old = ws.fileUri('main.typ');
        ws.resetWorkspace('other');
        expect(ws.pathOfUri(old)).toBeNull();
        expect(ws.pathOfUri(ws.fileUri('main.typ'))).toBe('main.typ');
    });

    it('opens the file of a definition at its position', async () => {
        const { ws, editor } = await setup();
        await ws.revealSourcePosition({ path: 'chapters/intro.typ', line: 1, column: 3 });
        expect(ws.getActivePath()).toBe('chapters/intro.typ');
        expect(editor.getModel().uri).toEqual(ws.fileUri('chapters/intro.typ'));
        expect(editor.setPosition).toHaveBeenCalledWith({ lineNumber: 1, column: 3 });
    });
});
