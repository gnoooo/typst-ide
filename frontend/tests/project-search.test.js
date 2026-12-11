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
vi.mock('../src/js/modal.js', () => ({
    openModal: ({ body }) => { document.body.replaceChildren(body); return modal; },
}));
const showToast = vi.fn();
vi.mock('../src/js/toast.js', () => ({ showToast: (...a) => showToast(...a) }));
let project = { path: '/p' };
vi.mock('../src/js/project.js', () => ({
    getCurrentProject: () => project,
    flushPendingSave: vi.fn(async () => {}),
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
    beforeEach(() => { invoke.mockReset(); modal.close.mockReset(); project = { path: '/p' }; });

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
