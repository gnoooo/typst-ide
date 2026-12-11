/**
 * tests/main-file-delete.test.js
 *  The main (.typ) source file must never be deletable: no delete action in
 *  the tree/context menu, and handleDelete itself refuses with a toast.
 */
import { describe, it, expect, vi, beforeEach } from 'vitest';

const project = { name: 'p', path: '/proj', typFile: 'main.typ' };

vi.mock('../src/i18n/index.js', () => ({ t: (k) => k }));
vi.mock('../src/js/modal.js', () => ({
    openModal: vi.fn(),
    showConfirm: vi.fn(async () => true),
    showPrompt: vi.fn(),
}));
vi.mock('../src/js/toast.js', () => ({ showToast: vi.fn() }));
vi.mock('../src/js/project.js', () => ({
    getCurrentProject: () => project,
    flushPendingSave: vi.fn(async () => true),
}));
vi.mock('../src/js/workspace.js', () => ({
    renameOpenFiles: vi.fn(),
    closeDeletedFiles: vi.fn(),
}));
vi.mock('../src/js/editor.js', () => ({ getEditor: () => null, insertImageAtCursor: vi.fn() }));
vi.mock('../src/js/manage_files/wire.js', () => ({ wireGet: () => vi.fn() }));
vi.mock('../src/js/manage_files/state.js', () => ({
    getFiles: () => [],
    filterFiles: vi.fn(),
    addExpanded: vi.fn(),
    removeExpandedWithPrefix: vi.fn(),
}));
vi.mock('../src/js/utils/error-codes.js', () => ({ isUserCancelled: () => false }));
vi.mock('../src/js/bibliography/sources.js', () => ({ openSources: vi.fn() }));

const invoke = vi.fn(async () => null);
globalThis.window = { __TAURI__: { core: { invoke } } };
globalThis.document = { addEventListener: vi.fn() };

const { handleDelete } = await import('../src/js/manage_files/operations.js');
const { buildContextItems } = await import('../src/js/manage_files/context-menu.js');
const { showToast } = await import('../src/js/toast.js');
const { showConfirm } = await import('../src/js/modal.js');

const node = (rel) => ({ relative_path: rel, name: rel, is_dir: false, extension: 'typ' });
const li = { remove: vi.fn() };

describe('main file deletion', () => {
    beforeEach(() => { vi.clearAllMocks(); });

    it('handleDelete refuses the main file with a warning toast', async () => {
        await handleDelete('main.typ', li, {}, null);
        expect(showToast).toHaveBeenCalledWith('warning', 'file.delete_main_forbidden');
        expect(showConfirm).not.toHaveBeenCalled();
        expect(invoke).not.toHaveBeenCalled();
        expect(li.remove).not.toHaveBeenCalled();
    });

    it('handleDelete still deletes other files', async () => {
        await handleDelete('notes.typ', li, {}, null);
        expect(invoke).toHaveBeenCalledWith('delete_file_or_dir', { path: '/proj/notes.typ' });
        expect(li.remove).toHaveBeenCalled();
    });

    it('context menu hides delete for the main file only', () => {
        const mainItems = buildContextItems(node('main.typ'), null, li, {});
        expect(mainItems.some((i) => i.icon === 'delete')).toBe(false);
        const otherItems = buildContextItems(node('notes.typ'), null, li, {});
        expect(otherItems.some((i) => i.icon === 'delete')).toBe(true);
    });
});
