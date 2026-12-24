/**
 * tests/launch-project.test.js
 *  A `.typ` file given on the command line (a double-click in the file
 *  manager) opens its folder as the project, with the file as main file.
 */
import { describe, it, expect, vi } from 'vitest';

vi.mock('../src/i18n/index.js', () => ({ t: (k) => k }));
vi.mock('../src/js/toast.js', () => ({ showToast: vi.fn() }));
vi.mock('../src/js/modal.js', () => ({ showPrompt: vi.fn() }));

let launch;
const invoke = vi.fn(async (cmd, args) => {
    if (cmd === 'take_launch_project') {
        if (launch instanceof Error) throw launch;
        return launch;
    }
    if (cmd === 'open_project') {
        return { name: 'proj', path: args.dirPath, typ_file: args.typFile ?? 'main.typ', content: 'disk' };
    }
    return null;
});

async function load() {
    vi.resetModules();
    invoke.mockClear();
    globalThis.window = {
        __TAURI__: {
            core: { invoke },
            path: { appDataDir: async () => '/data' },
            window: { getCurrentWindow: () => ({ label: 'other', onCloseRequested: vi.fn() }) },
        },
        addEventListener: vi.fn(),
    };
    globalThis.document = { getElementById: () => null };
    globalThis.sessionStorage = { removeItem: vi.fn() };
    return import('../src/js/project.js');
}

const calls = (cmd) => invoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args);

describe('project given on the command line', () => {
    it('opens the folder of a .typ file with the file as main file', async () => {
        launch = { dir: '/proj', typ_file: 'chapter.typ' };
        const mod = await load();
        const setContent = vi.fn();

        expect(await mod.openLaunchProject(setContent)).toBe(true);
        expect(calls('open_project')).toEqual([{ dirPath: '/proj', typFile: 'chapter.typ' }]);
        expect(calls('activate_project')).toEqual([{ dirPath: '/proj' }]);
        expect(mod.getCurrentProject()).toMatchObject({ path: '/proj', typFile: 'chapter.typ' });
        expect(setContent).toHaveBeenCalledWith('disk');
    });

    it('lets the backend choose the main file of a folder', async () => {
        launch = { dir: '/proj', typ_file: null };
        const mod = await load();

        expect(await mod.openLaunchProject(vi.fn())).toBe(true);
        expect(calls('open_project')).toEqual([{ dirPath: '/proj', typFile: null }]);
        expect(mod.getCurrentProject()?.typFile).toBe('main.typ');
    });

    it('opens nothing without a launch project, or when it cannot be read', async () => {
        for (const value of [null, new Error('no state')]) {
            launch = value;
            const mod = await load();
            expect(await mod.openLaunchProject(vi.fn())).toBe(false);
            expect(calls('open_project')).toEqual([]);
            expect(mod.getCurrentProject()).toBeNull();
        }
    });
});
