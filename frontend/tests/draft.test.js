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

    it('createNewProject moves the draft into the new project', async () => {
        vi.doMock('../src/js/modal.js', () => ({ showPrompt: async () => 'essay' }));
        const project = await freshProject();
        let draft = 'typed before';
        invoke.mockImplementation(async (cmd, args) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'create_project') return '/parent/essay';
            if (cmd === 'read_file' && args.path === DRAFT_PATH) return draft;
            if (cmd === 'save_file' && args.path === DRAFT_PATH) draft = args.content;
            return undefined;
        });
        project.scheduleAutosave(() => 'scratch text'); // still debounced
        const editor = vi.fn();
        await project.createNewProject(editor);
        expect(invoke).toHaveBeenCalledWith('create_project', { name: 'essay', basePath: '/parent', content: 'scratch text' });
        expect(editor).toHaveBeenCalledWith('scratch text');

        // From an open project, the new one starts empty.
        await project.createNewProject(editor);
        expect(invoke).toHaveBeenLastCalledWith('activate_project', { dirPath: '/parent/essay' });
        expect(editor).toHaveBeenLastCalledWith('');
        vi.doUnmock('../src/js/modal.js');
    });

    it('createNewProject creates nothing when the draft cannot be saved', async () => {
        vi.doMock('../src/js/modal.js', () => ({ showPrompt: async () => 'essay' }));
        const project = await freshProject();
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'save_file') throw 'disk full';
            return undefined;
        });
        project.scheduleAutosave(() => 'scratch text');
        await project.createNewProject(vi.fn());
        expect(invoke).not.toHaveBeenCalledWith('create_project', expect.anything());
        vi.doUnmock('../src/js/modal.js');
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

    it('aborts the switch when the old project autosave fails, and keeps the edits for a retry', async () => {
        const project = await freshProject();
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'open_project') return { name: 'old', path: '/proj-old', typ_file: 'main.typ', content: 'old content' };
            if (cmd === 'activate_project') return undefined;
            return undefined;
        });
        await project.openProject(vi.fn());
        invoke.mockClear();

        // Type, then try to switch before the debounce fired. The save fails
        // (disk full, revoked grant, ...): the backend root must not move while
        // the old project still has unwritten content.
        project.scheduleAutosave(() => 'precious edits');
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'open_project') return { name: 'new', path: '/proj-new', typ_file: 'main.typ', content: 'new content' };
            if (cmd === 'activate_project') return undefined;
            if (cmd === 'save_file') throw 'disk full';
            return undefined;
        });

        const secondEditor = vi.fn();
        await project.openProject(secondEditor);

        expect(invoke).not.toHaveBeenCalledWith('activate_project', expect.anything());
        expect(secondEditor).not.toHaveBeenCalled();
        expect(project.getCurrentProject().path).toBe('/proj-old');

        // The failed content is retried on the next flush (pagehide, next
        // switch) instead of being silently dropped.
        invoke.mockImplementation(async () => undefined);
        invoke.mockClear();
        expect(await project.flushPendingSave()).toBe(true);
        expect(invoke).toHaveBeenCalledWith('save_file', {
            path: '/proj-old/main.typ',
            content: 'precious edits',
        });
    });

    it('aborts the switch and keeps the scratch draft when its flush fails', async () => {
        const showToast = vi.fn();
        vi.doMock('../src/js/toast.js', () => ({ showToast }));
        const project = await freshProject();
        project.scheduleAutosave('scratch text');
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'open_project') return { name: 'p', path: '/proj', typ_file: 'main.typ', content: 'proj content' };
            if (cmd === 'activate_project') return undefined;
            if (cmd === 'save_file') throw 'app-data unwritable';
            return undefined;
        });

        const editor = vi.fn();
        await project.openProject(editor);

        expect(invoke).not.toHaveBeenCalledWith('activate_project', expect.anything());
        expect(editor).not.toHaveBeenCalled();
        expect(project.getCurrentProject()).toBeNull();
        // The draft is the only copy of the scratch text: it must not be cleared.
        expect(invoke).not.toHaveBeenCalledWith('save_file', { path: DRAFT_PATH, content: '' });
        // The refusal is explained (the draft autosave itself stays silent).
        expect(showToast).toHaveBeenCalledWith('error', 'project.save_error');
        vi.doUnmock('../src/js/toast.js');
    });

    it('waits for a save already in flight before switching roots', async () => {
        const project = await freshProject();
        const events = [];
        let release;
        const gate = new Promise((resolve) => { release = resolve; });
        invoke.mockImplementation(async (cmd, args) => {
            if (cmd === 'open_folder_dialog') return '/parent';
            if (cmd === 'open_project') return { name: 'old', path: '/proj-old', typ_file: 'main.typ', content: 'old content' };
            if (cmd === 'activate_project') { events.push('activate'); return undefined; }
            if (cmd === 'save_file') {
                // Only the autosave of the typed text is gated: the draft
                // clearing write of the first open must not block.
                if (args?.content === 'typed') {
                    events.push('save:start');
                    await gate;
                    events.push('save:end');
                }
            }
            return undefined;
        });
        await project.openProject(vi.fn());
        events.length = 0;

        // The debounce fires just before the user switches: the write is in
        // flight when the new project is opened.
        project.scheduleAutosave(() => 'typed');
        await vi.advanceTimersByTimeAsync(800);
        expect(events).toEqual(['save:start']);

        const switched = project.openProject(vi.fn());
        await vi.advanceTimersByTimeAsync(0);
        expect(events).toEqual(['save:start']); // root not switched yet

        release();
        await switched;
        expect(events).toEqual(['save:start', 'save:end', 'activate']);
    });
});
