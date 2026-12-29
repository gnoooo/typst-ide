// @vitest-environment jsdom
/**
 * tests/history-structures.test.js
 *  History dialog (list after an addition, local time) and the units offered
 *  by the structure dialogs.
 */
import { describe, it, expect, vi, beforeEach } from 'vitest';

vi.mock('../src/i18n/index.js', () => ({ t: (k, p) => (p?.time ? `${k} ${p.time}` : k), getLang: () => 'fr' }));
vi.mock('../src/js/toast.js', () => ({ showToast: vi.fn() }));
vi.mock('../src/js/editor.js', () => ({ getEditor: () => null, getCurrentFontFamily: () => 'mono' }));
vi.mock('../src/js/project.js', () => ({ openProjectFromPath: vi.fn(), getCurrentProject: () => null }));
vi.mock('../src/js/workspace.js', () => ({ resetWorkspace: vi.fn(), pathFromActiveFile: (p) => p }));

let entries;
window.__TAURI__ = {
    core: {
        invoke: async (cmd, args) => {
            if (cmd === 'get_history') return [...entries];
            if (cmd === 'add_history_entry') { entries.push(entry(args.name, args.path)); return true; }
            if (cmd === 'open_project') return { content: '' };
            return null;
        },
    },
};
const entry = (name, path) => ({ id: name, name, path, created_at: '2026-12-29 10:00:00', updated_at: '2026-07-01 10:00:00' });
const button = (label) => [...document.querySelectorAll('button')].filter((b) => b.textContent === label).at(-1);

describe('history', () => {
    beforeEach(() => { document.body.replaceChildren(); entries = [entry('old', '/old')]; });

    it('lists a project as soon as it is added', async () => {
        const { openHistory } = await import('../src/js/history.js');
        await openHistory();
        button('history.add_title').click();
        await vi.waitFor(() => expect(document.getElementById('history-entry-path-input')).not.toBeNull());
        document.getElementById('history-entry-path-input').value = '/new';
        button('modal.add').click();
        await vi.waitFor(() => expect(document.getElementById('history-new')).not.toBeNull());
        // Only the refreshed list stays open.
        await vi.waitFor(() => expect(document.querySelectorAll('.ide-modal-overlay').length).toBe(1));
    });

    it('shows the UTC dates of the database in local time', async () => {
        vi.stubEnv('TZ', 'Europe/Paris');
        const { openHistory } = await import('../src/js/history.js');
        await openHistory();
        document.querySelector('.view-history-entry-btn').click();
        await vi.waitFor(() => expect(document.getElementById('note-preview-metadata')).not.toBeNull());
        const text = document.getElementById('note-preview-metadata').textContent;
        expect(text).toContain('created_at 11:00');
        expect(text).toContain('updated_at 12:00');
        vi.unstubAllEnvs();
    });
});

it('the structure dialogs only offer units Typst knows', async () => {
    const { STRUCT_ELEMENTS } = await import('../src/js/structures.js');
    for (const id of ['table', 'grid', 'rect']) {
        document.body.replaceChildren();
        STRUCT_ELEMENTS.find((s) => s.id === id).openModal();
        const units = [...document.querySelectorAll('select[id*="-select-"] option')].map((o) => o.value);
        expect(units).toContain('in');
        expect(units.filter((u) => !['pt', 'mm', 'cm', 'in', '%'].includes(u))).toEqual([]);
    }
});
