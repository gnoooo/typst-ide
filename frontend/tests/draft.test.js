import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

// project.js grabs `window.__TAURI__.core` (and touches sessionStorage/document) at call time,
// and node provides none of these globals, config.test.js works around this by mocking the whole
// module. The draft logic must be tested for real, so we stub the same globals instead.
const invoke = vi.fn();
const appDataDir = vi.fn();
globalThis.window = {
    __TAURI__: { core: { invoke }, path: { appDataDir } },
    addEventListener: vi.fn(), // pagehide handler adds itself at module load
};
globalThis.document = { getElementById: () => null };
globalThis.sessionStorage = { removeItem: vi.fn() };

const DRAFT_PATH = '/data/draft.typ';

/** Reload project.js so module state (currentProject, pendingSave) resets per case. */
async function freshProject() {
    vi.resetModules();
    return await import('../src/js/project.js');
}

describe('project-less draft persistence', () => {
    beforeEach(() => {
        vi.useFakeTimers();
        invoke.mockReset();
        appDataDir.mockImplementation(async () => '/data');
    });
    afterEach(() => { vi.useRealTimers(); });

    it('autosaves typings to {app-data}/draft.typ while no project is open', async () => {
        const project = await freshProject();
        project.scheduleAutosave(() => 'scratch text');
        expect(invoke).not.toHaveBeenCalled(); // debounced
        await vi.advanceTimersByTimeAsync(800);
        expect(invoke).toHaveBeenCalledWith('save_file', { path: DRAFT_PATH, content: 'scratch text' });
    });

    it('flushPendingSave also reaches the draft file (pagehide reload path)', async () => {
        const project = await freshProject();
        project.scheduleAutosave('scratch text');
        await project.flushPendingSave();
        expect(invoke).toHaveBeenCalledWith('save_file', { path: DRAFT_PATH, content: 'scratch text' });
    });

    it('readDraft returns the stored content, or null when the file is missing', async () => {
        const project = await freshProject();
        invoke.mockImplementation((cmd, { path }) => path === DRAFT_PATH ? Promise.resolve('typed before') : Promise.reject('bad path'));
        expect(await project.readDraft()).toBe('typed before');
        invoke.mockRejectedValue('No such file');
        invoke.mockClear();
        expect(await project.readDraft()).toBeNull();
    });

    it('openProject switches the save target to the project and empties the draft', async () => {
        const project = await freshProject();
        project.scheduleAutosave(() => 'scratch text');
        await vi.advanceTimersByTimeAsync(800); // draftless flush completed
        invoke.mockClear();
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'open_project') return { name: 'p', path: '/proj', typ_file: 'main.typ', content: 'proj content' };
            if (cmd === 'activate_project') return undefined;
            return undefined;
        });
        await project.openProject(() => {});
        expect(invoke).toHaveBeenCalledWith('save_file', { path: DRAFT_PATH, content: '' });
        expect(invoke).toHaveBeenCalledWith('activate_project', { dirPath: '/proj' });

        project.scheduleAutosave(() => 'updated in project');
        await vi.advanceTimersByTimeAsync(800);
        expect(invoke).toHaveBeenCalledWith('save_file', { path: '/proj/main.typ', content: 'updated in project' });
        const draftCalls = invoke.mock.calls.filter(([, args]) => args?.path === DRAFT_PATH);
        expect(draftCalls).toHaveLength(1); // only the emptying write, never the project typing
    });

    it('flushes the old project save BEFORE activating the new root, then swaps the editor', async () => {
        const project = await freshProject();
        const events = [];
        let opened = 0;
        invoke.mockImplementation(async (cmd, args) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'open_project') {
                opened += 1;
                return opened === 1
                    ? { name: 'old', path: '/proj-old', typ_file: 'main.typ', content: 'old content' }
                    : { name: 'new', path: '/proj-new', typ_file: 'main.typ', content: 'new content' };
            }
            if (cmd === 'activate_project') {
                events.push(`activate:${args.dirPath}`);
                return undefined;
            }
            if (cmd === 'save_file') {
                events.push(`save:${args.path}:${args.content}`);
                return undefined;
            }
            return undefined;
        });

        // First project: the editor now holds its content.
        const firstEditor = vi.fn();
        await project.openProject(firstEditor);
        expect(firstEditor).toHaveBeenCalledWith('old content');

        // Type in the old project; the autosave is still debounced when the
        // user opens another project.
        project.scheduleAutosave(() => 'unsaved old text');
        events.length = 0;

        const secondEditor = vi.fn((content) => events.push(`editor:${content}`));
        await project.openProject(secondEditor);

        // The pending save must reach the OLD project while its root is still
        // anchored, i.e. before activate_project switches the backend root.
        expect(events).toContain('save:/proj-old/main.typ:unsaved old text');
        expect(events).toContain('activate:/proj-new');
        expect(events.indexOf('save:/proj-old/main.typ:unsaved old text')).toBeLessThan(
            events.indexOf('activate:/proj-new'),
        );
        // The editor is only overwritten once the new root is active.
        expect(events.indexOf('activate:/proj-new')).toBeLessThan(
            events.indexOf('editor:new content'),
        );
        expect(secondEditor).toHaveBeenCalledWith('new content');
        expect(project.getCurrentProject().path).toBe('/proj-new');
    });

    it('keeps the old project active when activate_project fails', async () => {
        const project = await freshProject();
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'open_project') return { name: 'new', path: '/proj-new', typ_file: 'main.typ', content: 'new content' };
            if (cmd === 'activate_project') return undefined;
            return undefined;
        });

        const oldEditor = vi.fn();
        await project.openProject(oldEditor);
        expect(oldEditor).toHaveBeenCalledWith('new content');

        // A second open whose activation fails must not overwrite the editor
        // nor the current project.
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'open_project') return { name: 'other', path: '/proj-other', typ_file: 'main.typ', content: 'other content' };
            if (cmd === 'activate_project') throw 'Dossier non autorisé';
            return undefined;
        });
        const editor = vi.fn();
        await project.openProject(editor);
        expect(editor).not.toHaveBeenCalled();
        expect(project.getCurrentProject().path).toBe('/proj-new');

        // The next autosave still targets the still-active project.
        project.scheduleAutosave(() => 'after failed switch');
        await vi.advanceTimersByTimeAsync(800);
        expect(invoke).toHaveBeenCalledWith('save_file', { path: '/proj-new/main.typ', content: 'after failed switch' });
    });
});
