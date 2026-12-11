import { describe, it, expect, vi, beforeEach } from 'vitest';
import { JSDOM } from 'jsdom';

const dom = new JSDOM('<!doctype html><html><body></body></html>', { url: 'http://localhost/' });
globalThis.window = dom.window;
globalThis.document = dom.window.document;
globalThis.HTMLElement = dom.window.HTMLElement;

vi.mock('../src/i18n/index.js', () => ({
    t: (k, p) => (p ? `${k}:${JSON.stringify(p)}` : k),
}));
const invoke = vi.fn();
dom.window.__TAURI__ = { core: { invoke: (...a) => invoke(...a) } };
const modal = { close: vi.fn() };
const showConfirm = vi.fn(async () => true);
vi.mock('../src/js/modal.js', () => ({
    openModal: ({ body }) => { document.body.replaceChildren(body); return modal; },
    showConfirm: (...a) => showConfirm(...a),
}));
const showToast = vi.fn();
vi.mock('../src/js/toast.js', () => ({ showToast: (...a) => showToast(...a) }));
let project = { path: '/p' };
let flushOk = true;
vi.mock('../src/js/project.js', () => ({
    getCurrentProject: () => project,
    flushPendingSave: vi.fn(async () => flushOk),
}));

const { groupByFile, renderResults, summary, openProjectSearch } = await import('../src/js/project-search.js');

const hit = (path, line, preview = 'say hello there', s = 4, e = 9) => ({
    path, line, column: s + 1, length: e - s, preview, preview_start: s, preview_end: e,
});

describe('groupByFile', () => {
    it('keeps the result order and groups consecutive files', () => {
        const groups = groupByFile([hit('a.typ', 1), hit('a.typ', 3), hit('b/c.typ', 2)]);
        expect(groups.map(g => [g.path, g.hits.length])).toEqual([['a.typ', 2], ['b/c.typ', 1]]);
    });
});

describe('renderResults', () => {
    it('adds replace buttons in replace mode only', () => {
        const list = document.createElement('ul');
        const results = { hits: [hit('a.typ', 7)], truncated: false };
        renderResults(list, results, vi.fn());
        expect(list.querySelector('.project-search-replace-one')).toBeNull();
        const onReplace = { file: vi.fn(), hit: vi.fn() };
        renderResults(list, results, vi.fn(), onReplace);
        const [fileBtn, hitBtn] = list.querySelectorAll('.project-search-replace-one');
        fileBtn.click();
        hitBtn.click();
        expect(onReplace.file).toHaveBeenCalledWith('a.typ');
        expect(onReplace.hit).toHaveBeenCalledWith(expect.objectContaining({ line: 7 }));
    });

    it('renders file headers and hits with the match marked as text', () => {
        const list = document.createElement('ul');
        const onChoose = vi.fn();
        renderResults(list, { hits: [hit('a.typ', 7, '<b>x</b> hello', 9, 14)], truncated: false }, onChoose);
        expect(list.querySelector('.project-search-file').textContent).toBe('a.typ1');
        expect(list.querySelector('mark').textContent).toBe('hello');
        expect(list.querySelector('b')).toBeNull();
        list.querySelector('.project-search-hit').click();
        expect(onChoose).toHaveBeenCalledWith(expect.objectContaining({ line: 7 }));
    });
});

describe('summary', () => {
    it('asks for a longer query, reports none, counts and truncation', () => {
        expect(summary({ hits: [] }, 'a')).toBe('search.hint');
        expect(summary({ hits: [] }, 'abc')).toBe('search.none');
        expect(summary({ hits: [hit('a', 1), hit('b', 1)], truncated: false }, 'abc'))
            .toBe('search.count:{"hits":2,"files":2}');
        expect(summary({ hits: [hit('a', 1)], truncated: true }, 'abc')).toMatch(/^search.count_truncated/);
    });
});

describe('openProjectSearch', () => {
    beforeEach(() => {
        invoke.mockReset(); modal.close.mockReset(); showToast.mockReset(); showConfirm.mockClear();
        project = { path: '/p' }; flushOk = true;
    });

    it('needs an open project', () => {
        project = null;
        expect(openProjectSearch({ onReveal: vi.fn() })).toBeNull();
        expect(showToast).toHaveBeenCalledWith('search.no_project', 'info');
    });

    it('searches the initial query and reveals the chosen hit', async () => {
        invoke.mockResolvedValue({ hits: [hit('a.typ', 2)], truncated: false });
        const onReveal = vi.fn();
        openProjectSearch({ initial: 'hello', onReveal });
        await new Promise(r => setTimeout(r, 0));
        expect(invoke).toHaveBeenCalledWith('search_in_project', { query: 'hello', caseSensitive: false });
        const input = document.querySelector('.project-search-input');
        input.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter' }));
        expect(modal.close).toHaveBeenCalled();
        expect(onReveal).toHaveBeenCalledWith(expect.objectContaining({ path: 'a.typ', line: 2 }));
    });

    it('does not start with a multi-line selection', () => {
        openProjectSearch({ initial: 'a\nb', onReveal: vi.fn() });
        expect(document.querySelector('.project-search-input').value).toBe('');
        expect(invoke).not.toHaveBeenCalled();
    });
});

describe('replace in project', () => {
    beforeEach(() => {
        invoke.mockReset(); showToast.mockReset(); showConfirm.mockClear();
        project = { path: '/p' }; flushOk = true;
    });
    const tick = () => new Promise(r => setTimeout(r, 0));
    const hits = { hits: [hit('a.typ', 2), hit('a.typ', 5), hit('b.typ', 1)], truncated: false };

    async function openWithReplace(opts = {}) {
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'search_in_project') return hits;
            if (cmd === 'replace_in_project') return { files: [{ path: 'a.typ', count: 2 }, { path: 'b.typ', count: 1 }], failed: [] };
            if (cmd === 'read_file') return 'new a';
            return undefined;
        });
        const onReplaced = vi.fn();
        openProjectSearch({ initial: 'hello', onReveal: vi.fn(), onReplaced, getOpenPaths: () => ['a.typ'], ...opts });
        await tick();
        document.querySelector('.project-search-toggle').click();
        document.querySelector('.project-search-replacement').value = 'bye';
        return onReplaced;
    }
    const replaceCalls = () => invoke.mock.calls.filter(([c]) => c === 'replace_in_project').map(([, a]) => a);

    it('replace all asks first, replaces the listed files and refreshes the open ones', async () => {
        const onReplaced = await openWithReplace();
        document.querySelector('.project-search-replace-all').click();
        await tick(); await tick(); await tick();
        expect(showConfirm).toHaveBeenCalledTimes(1);
        expect(replaceCalls()).toEqual([{
            query: 'hello', replacement: 'bye', caseSensitive: false,
            targets: [{ path: 'a.typ' }, { path: 'b.typ' }],
        }]);
        expect(onReplaced).toHaveBeenCalledWith([{ path: 'a.typ', content: 'new a' }]);
        expect(showToast).toHaveBeenCalledWith('search.replace_done:{"count":3,"files":2}', 'success');
        // Searched again afterwards.
        expect(invoke.mock.calls.filter(([c]) => c === 'search_in_project')).toHaveLength(2);
    });

    it('replace all does nothing when the confirmation is declined', async () => {
        await openWithReplace();
        showConfirm.mockResolvedValueOnce(false);
        document.querySelector('.project-search-replace-all').click();
        await tick(); await tick();
        expect(replaceCalls()).toEqual([]);
    });

    it('replaces a single match without asking', async () => {
        await openWithReplace();
        document.querySelectorAll('.project-search-item .project-search-replace-one')[1].click();
        await tick(); await tick(); await tick();
        expect(showConfirm).not.toHaveBeenCalled();
        expect(replaceCalls()[0].targets).toEqual([{ path: 'a.typ', line: 5, column: 5 }]);
    });

    it('replaces nothing when the editor could not be saved', async () => {
        await openWithReplace();
        flushOk = false;
        document.querySelector('.project-search-file .project-search-replace-one').click();
        await tick(); await tick();
        expect(replaceCalls()).toEqual([]);
        expect(showToast).toHaveBeenCalledWith('search.replace_save_first', 'error');
    });
});
