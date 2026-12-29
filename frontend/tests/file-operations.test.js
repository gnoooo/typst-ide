/**
 * tests/file-operations.test.js
 *  Renaming or moving a file or folder: the old -> new path mapping, and the
 *  rewrite of the quoted references in the editor.
 */
import { describe, it, expect, vi, beforeEach } from 'vitest';

const project = { name: 'p', path: '/proj', typFile: 'main.typ' };
let files = [];
let confirmAnswer = true;
let editor = null;

vi.mock('../src/i18n/index.js', () => ({ t: (k) => k }));
vi.mock('../src/js/modal.js', () => ({
    openModal: vi.fn(),
    showConfirm: vi.fn(async () => confirmAnswer),
    showPrompt: vi.fn(),
}));
const showToast = vi.fn();
vi.mock('../src/js/toast.js', () => ({ showToast: (...a) => showToast(...a) }));
vi.mock('../src/js/project.js', () => ({
    getCurrentProject: () => project,
    flushPendingSave: vi.fn(async () => true),
    withAutosaveHeld: async (fn) => fn(),
}));
const renameOpenFiles = vi.fn();
vi.mock('../src/js/workspace.js', () => ({
    renameOpenFiles: (...a) => renameOpenFiles(...a),
    closeDeletedFiles: vi.fn(),
}));
vi.mock('../src/js/editor.js', () => ({ getEditor: () => editor }));
// The tree refresh lists the files under their new paths, like the real one.
const refresh = vi.fn(async () => {
    files = files.map((f) => ({ relative_path: f.relative_path.replace(/^chapters\//, 'parts/') }));
});
vi.mock('../src/js/manage_files/wire.js', () => ({ wireGet: () => refresh }));
vi.mock('../src/js/manage_files/state.js', () => ({
    getFiles: () => files,
    filterFiles: vi.fn(),
    addExpanded: vi.fn(),
    removeExpandedWithPrefix: vi.fn(),
}));
vi.mock('../src/js/utils/error-codes.js', () => ({ isUserCancelled: () => false }));

const invoke = vi.fn(async () => null);
globalThis.window = { __TAURI__: { core: { invoke } } };
globalThis.document = { addEventListener: vi.fn() };

const { buildPathMapping, updateEditorReferences, handleMove } = await import('../src/js/manage_files/operations.js');

/** A Monaco-like editor holding `text`, applying the edits it is given. */
function fakeEditor(text) {
    let value = text;
    const offsetAt = ({ lineNumber, column }) => {
        const lines = value.split('\n');
        let offset = 0;
        for (let i = 0; i < lineNumber - 1; i++) offset += lines[i].length + 1;
        return offset + column - 1;
    };
    const model = {
        getValue: () => value,
        getPositionAt(offset) {
            const before = value.slice(0, offset).split('\n');
            return { lineNumber: before.length, column: before[before.length - 1].length + 1 };
        },
    };
    return {
        getModel: () => model,
        focus: vi.fn(),
        executeEdits: vi.fn((_source, edits) => {
            const sorted = [...edits].sort((a, b) =>
                offsetAt({ lineNumber: b.range.startLineNumber, column: b.range.startColumn })
                - offsetAt({ lineNumber: a.range.startLineNumber, column: a.range.startColumn }));
            for (const edit of sorted) {
                const start = offsetAt({ lineNumber: edit.range.startLineNumber, column: edit.range.startColumn });
                const end = offsetAt({ lineNumber: edit.range.endLineNumber, column: edit.range.endColumn });
                value = value.slice(0, start) + edit.text + value.slice(end);
            }
        }),
        text: () => value,
    };
}

beforeEach(() => {
    files = [];
    confirmAnswer = true;
    editor = null;
    invoke.mockClear();
    renameOpenFiles.mockClear();
    showToast.mockClear();
});

describe('canMoveInto', () => {
    it('allows parent folders, refuses the folder itself, its subfolders and the current one', async () => {
        const { canMoveInto } = await import('../src/js/manage_files/utils.js');
        const into = (path) => ['a', 'a/b', 'a/b/c', 'ab'].filter((folder) => canMoveInto(path, folder));
        expect(into('a/b/x.png')).toEqual(['a', 'a/b/c', 'ab']);
        expect(into('a/b')).toEqual(['ab']);
        expect(into('a')).toEqual(['ab']);
    });
});

describe('buildPathMapping', () => {
    it('maps a file, and every file of a folder', () => {
        files = [
            { relative_path: 'chapters/intro.typ' },
            { relative_path: 'chapters/img/a.png' },
            { relative_path: 'chapters2/other.typ' },
            { relative_path: 'main.typ' },
        ];
        expect(buildPathMapping('chapters', 'parts')).toEqual({
            chapters: 'parts',
            'chapters/intro.typ': 'parts/intro.typ',
            'chapters/img/a.png': 'parts/img/a.png',
        });
        expect(buildPathMapping('main.typ', 'main.typ')).toEqual({});
    });
});

describe('updateEditorReferences', () => {
    it('rewrites only the quoted paths, after asking', async () => {
        editor = fakeEditor('#include "chapters/intro.typ"\n#image("chapters/img/a.png")\nchapters/intro.typ stays\n#include "chapters/intro.typ"');
        await updateEditorReferences({ 'chapters/intro.typ': 'parts/intro.typ', 'chapters/img/a.png': 'parts/img/a.png' });
        expect(editor.text()).toBe('#include "parts/intro.typ"\n#image("parts/img/a.png")\nchapters/intro.typ stays\n#include "parts/intro.typ"');
        expect(showToast).toHaveBeenCalledWith('success', 'file.ref_updated');
    });

    it('changes nothing when the user declines', async () => {
        confirmAnswer = false;
        editor = fakeEditor('#include "a.typ"');
        await updateEditorReferences({ 'a.typ': 'b.typ' });
        expect(editor.text()).toBe('#include "a.typ"');
        expect(editor.executeEdits).not.toHaveBeenCalled();
    });
});

describe('handleMove', () => {
    it('moves a folder and updates the references to its files', async () => {
        files = [
            { relative_path: 'chapters' },
            { relative_path: 'chapters/intro.typ' },
            { relative_path: 'parts' },
        ];
        editor = fakeEditor('#include "chapters/intro.typ"');
        await handleMove('chapters', 'archive', null, true);
        expect(invoke).toHaveBeenCalledWith('rename_file', { oldPath: '/proj/chapters', newPath: '/proj/archive/chapters' });
        expect(renameOpenFiles).toHaveBeenCalledWith({
            chapters: 'archive/chapters',
            'chapters/intro.typ': 'archive/chapters/intro.typ',
        });
        // The tree was refreshed in between: the mapping must still cover the folder's files.
        expect(editor.text()).toBe('#include "archive/chapters/intro.typ"');
    });

    it('refuses to move onto an existing name', async () => {
        files = [{ relative_path: 'a.typ' }, { relative_path: 'dir/a.typ' }];
        await handleMove('a.typ', 'dir', null, true);
        expect(invoke).not.toHaveBeenCalledWith('rename_file', expect.anything());
        expect(showToast).toHaveBeenCalledWith('error', 'file.rename_exists');
    });
});
