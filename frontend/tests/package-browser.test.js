import { describe, it, expect, vi, beforeEach } from 'vitest';
import { JSDOM } from 'jsdom';

const dom = new JSDOM('<!doctype html><html><body></body></html>', { url: 'http://localhost/' });
globalThis.window = dom.window;
globalThis.document = dom.window.document;

vi.mock('../src/i18n/index.js', () => ({
    t: (k, p) => (p ? `${k}:${JSON.stringify(p)}` : k),
}));
const invoke = vi.fn();
dom.window.__TAURI__ = { core: { invoke: (...a) => invoke(...a) } };
const modal = { close: vi.fn() };
vi.mock('../src/js/modal.js', () => ({
    openModal: ({ body }) => { document.body.replaceChildren(body); return modal; },
}));

const { filterPackages, importLine, universeUrl, packageItem, summary, openPackageBrowser, MAX_SHOWN } =
    await import('../src/js/package-browser.js');

const pkg = (name, extra = {}) => ({
    name, version: '1.0.0', versions: ['1.0.0'], description: '', keywords: [], categories: [],
    authors: [], license: null, repository: null, homepage: null, template: false, updated_at: 0, ...extra,
});
const PACKAGES = [
    pkg('cetz', { description: 'Drawing with Typst', keywords: ['draw', 'canvas'], updated_at: 3 }),
    pkg('fletcher', { description: 'Diagrams with arrows, built on cetz', keywords: ['diagram'], updated_at: 5 }),
    pkg('cetz-plot', { description: 'Plots for CeTZ', keywords: ['plot'], updated_at: 1 }),
    pkg('tablex', { description: 'More powerful tables', categories: ['layout'], updated_at: 2 }),
];
const names = (list) => list.map(p => p.name);

describe('filterPackages', () => {
    it('ranks exact names, then prefixes, then descriptions', () => {
        expect(names(filterPackages(PACKAGES, 'cetz'))).toEqual(['cetz', 'cetz-plot', 'fletcher']);
    });
    it('needs every word and searches keywords and categories', () => {
        expect(names(filterPackages(PACKAGES, 'draw canvas'))).toEqual(['cetz']);
        expect(names(filterPackages(PACKAGES, 'LAYOUT'))).toEqual(['tablex']);
        expect(filterPackages(PACKAGES, 'cetz nothing')).toEqual([]);
    });
    it('lists the most recently updated first without a query', () => {
        expect(names(filterPackages(PACKAGES, '  '))).toEqual(['fletcher', 'cetz', 'tablex', 'cetz-plot']);
    });
});

describe('packageItem', () => {
    it('inserts the import of the chosen version and opens links', () => {
        const onInsert = vi.fn();
        const openUrl = vi.fn();
        const li = packageItem(pkg('cetz', {
            version: '0.4.0', versions: ['0.4.0', '0.3.4'], description: '<b>x</b>',
            authors: ['Jane <jane@example.org>'], repository: 'https://github.com/x/cetz', template: true,
        }), onInsert, openUrl);
        expect(li.querySelector('.package-description').textContent).toBe('<b>x</b>');
        expect(li.querySelector('b')).toBeNull();
        expect(li.querySelector('.package-meta').textContent).toBe('Jane');
        expect(li.querySelector('.package-badge').textContent).toBe('packages.template');
        li.querySelector('.package-version').value = '0.3.4';
        li.querySelector('.package-insert').click();
        expect(onInsert).toHaveBeenCalledWith('#import "@preview/cetz:0.3.4": *', 'cetz');
        const [universe, repo] = li.querySelectorAll('.package-link');
        universe.click();
        repo.click();
        expect(openUrl.mock.calls).toEqual([[universeUrl('cetz')], ['https://github.com/x/cetz']]);
    });
    it('never offers a non-https repository link', () => {
        const li = packageItem(pkg('x', { repository: 'javascript:alert(1)' }), vi.fn(), vi.fn());
        expect(li.querySelectorAll('.package-link')).toHaveLength(1);
    });
});

describe('summary and import line', () => {
    it('counts and marks an offline copy', () => {
        expect(importLine('a', '1.2.3')).toBe('#import "@preview/a:1.2.3": *');
        expect(summary({ stale: false }, 4, 4)).toBe('packages.count_all:{"total":4}');
        expect(summary({ stale: true, fetched_at: 0 }, 2, 9)).toMatch(/^packages.count:\{"shown":2,"total":9\} {2}· {2}packages.stale/);
    });
});

describe('openPackageBrowser', () => {
    beforeEach(() => { invoke.mockReset(); modal.close.mockReset(); });
    const tick = () => new Promise(r => setTimeout(r, 0));

    it('loads the index, filters it and inserts the import', async () => {
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'package_index') return { packages: PACKAGES, stale: false, fetched_at: 1 };
            if (cmd === 'package_local_versions') return [];
            return undefined;
        });
        const onInsert = vi.fn();
        openPackageBrowser({ onInsert, openUrl: vi.fn() });
        await tick();
        expect(invoke).toHaveBeenCalledWith('package_index', { refresh: false });
        expect(document.querySelectorAll('.package-item')).toHaveLength(4);
        const input = document.querySelector('.package-search');
        input.value = 'table';
        input.dispatchEvent(new window.Event('input'));
        await new Promise(r => setTimeout(r, 200));
        expect([...document.querySelectorAll('.package-name')].map(e => e.textContent)).toEqual(['tablex']);
        document.querySelector('.package-insert').click();
        expect(modal.close).toHaveBeenCalled();
        expect(onInsert).toHaveBeenCalledWith('#import "@preview/tablex:1.0.0": *', 'tablex');
    });

    it('shows at most MAX_SHOWN packages and the error when the index cannot load', async () => {
        const many = Array.from({ length: MAX_SHOWN + 5 }, (_, i) => pkg(`p${i}`));
        invoke.mockImplementation(async (cmd) => (cmd === 'package_index' ? { packages: many, stale: false } : []));
        openPackageBrowser({ onInsert: vi.fn(), openUrl: vi.fn() });
        await tick();
        expect(document.querySelectorAll('.package-item')).toHaveLength(MAX_SHOWN);
        expect(document.querySelector('.package-more').textContent).toBe('packages.more:{"count":5}');

        invoke.mockRejectedValue('offline');
        openPackageBrowser({ onInsert: vi.fn(), openUrl: vi.fn() });
        await tick();
        expect(document.querySelector('.project-search-status').textContent).toBe('packages.error:{"error":"offline"}');
    });
});
