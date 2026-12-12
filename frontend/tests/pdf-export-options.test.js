import { describe, it, expect, vi, beforeEach } from 'vitest';
import { JSDOM } from 'jsdom';

const dom = new JSDOM('<!doctype html><html><body></body></html>', { url: 'http://localhost/' });
globalThis.window = dom.window;
globalThis.document = dom.window.document;
globalThis.Option = dom.window.Option;
globalThis.localStorage = dom.window.localStorage;
globalThis.sessionStorage = dom.window.sessionStorage;

vi.mock('../src/i18n/index.js', () => ({
    t: (k, p) => (p ? `${k}:${JSON.stringify(p)}` : k),
}));
const invoke = vi.fn();
dom.window.__TAURI__ = { core: { invoke: (...a) => invoke(...a) } };
let opened;
vi.mock('../src/js/modal.js', () => ({
    openModal: (opts) => {
        document.body.replaceChildren(opts.body);
        opened = { ...opts, close: vi.fn(() => opts.onClose?.()) };
        return opened;
    },
}));

const {
    loadPdfExportChoice, savePdfExportChoice, pdfExportArgument, describePdfExport,
    standardLabel, openPdfExportOptions, ARCHIVE_STANDARDS,
} = await import('../src/js/pdf-export-options.js');

const PLAIN = { archive: '', ua: false, pages: '' };
const button = (label) => opened.buttons.find(b => b.label === label);

beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
    invoke.mockReset();
    opened = null;
});

describe('choice storage', () => {
    it('remembers the standards per project and the pages for the session', () => {
        savePdfExportChoice('/a', { archive: 'a-2b', ua: true, pages: ' 1-3 ' });
        expect(loadPdfExportChoice('/a')).toEqual({ archive: 'a-2b', ua: true, pages: '1-3' });
        expect(loadPdfExportChoice('/b')).toEqual(PLAIN);
        expect(JSON.parse(localStorage.getItem('pdf-export-standards:/a'))).toEqual({ archive: 'a-2b', ua: true });
        expect(localStorage.getItem('pdf-export-pages:/a')).toBeNull();
        expect(sessionStorage.getItem('pdf-export-pages:/a')).toBe('1-3');
    });
    it('forgets a plain choice and ignores unknown or broken values', () => {
        savePdfExportChoice('/a', { archive: 'a-2b', ua: false, pages: '2' });
        savePdfExportChoice('/a', PLAIN);
        expect(localStorage.length).toBe(0);
        expect(sessionStorage.length).toBe(0);
        localStorage.setItem('pdf-export-standards:/a', '{"archive": "a-9z", "ua": "yes"}');
        expect(loadPdfExportChoice('/a')).toEqual(PLAIN);
        localStorage.setItem('pdf-export-standards:/a', '{oops');
        expect(loadPdfExportChoice('/a')).toEqual(PLAIN);
    });
    it('keeps the choice made without a project apart', () => {
        savePdfExportChoice(null, { archive: 'a-3u', ua: false, pages: '' });
        expect(loadPdfExportChoice(null).archive).toBe('a-3u');
        expect(loadPdfExportChoice('/a').archive).toBe('');
    });
});

describe('export argument and summary', () => {
    it('lists the standards with Typst names', () => {
        expect(pdfExportArgument(PLAIN)).toEqual({ standards: [], pages: '' });
        expect(pdfExportArgument({ archive: 'a-2a', ua: true, pages: ' 5 ' }))
            .toEqual({ standards: ['a-2a', 'ua-1'], pages: '5' });
    });
    it('describes only what changes the PDF', () => {
        expect(describePdfExport(PLAIN)).toBe('');
        expect(describePdfExport({ archive: 'a-4f', ua: true, pages: '1-2' }))
            .toBe('PDF/A-4f, PDF/UA-1, pdf_options.summary_pages:{"pages":"1-2"}');
        expect(standardLabel('a-2b')).toBe('PDF/A-2b');
        expect(ARCHIVE_STANDARDS[0]).toBe('a-2b');
    });
});

describe('openPdfExportOptions', () => {
    it('shows the current choice, checks it with the backend, then saves it', async () => {
        savePdfExportChoice('/a', { archive: 'a-3b', ua: false, pages: '' });
        invoke.mockResolvedValue(null);
        const result = openPdfExportOptions('/a');
        const archive = document.querySelector('.pdf-options-archive');
        expect(archive.value).toBe('a-3b');
        expect(archive.options.length).toBe(ARCHIVE_STANDARDS.length + 1);
        document.querySelector('.pdf-options-ua').checked = true;
        document.querySelector('.pdf-options-pages').value = ' 2- ';
        await button('pdf_options.export').onClick();
        expect(invoke).toHaveBeenCalledWith('check_pdf_export', { pdf: { standards: ['a-3b', 'ua-1'], pages: '2-' } });
        expect(await result).toEqual({ choice: { archive: 'a-3b', ua: true, pages: '2-' }, exportNow: true });
        expect(loadPdfExportChoice('/a')).toEqual({ archive: 'a-3b', ua: true, pages: '2-' });
    });
    it('keeps the dialog open with the error of an invalid choice', async () => {
        invoke.mockRejectedValue('bad pages');
        const result = openPdfExportOptions('/a');
        document.querySelector('.pdf-options-pages').value = '3-1';
        await button('pdf_options.save').onClick();
        expect(document.querySelector('.ide-modal-error').textContent).toBe('bad pages');
        expect(opened.close).not.toHaveBeenCalled();
        expect(loadPdfExportChoice('/a')).toEqual(PLAIN);

        // Typing clears the error; a valid choice is saved without exporting.
        const pages = document.querySelector('.pdf-options-pages');
        pages.dispatchEvent(new dom.window.Event('input'));
        expect(document.querySelector('.ide-modal-error').textContent).toBe('');
        invoke.mockResolvedValue(null);
        pages.value = '1';
        await button('pdf_options.save').onClick();
        expect(await result).toEqual({ choice: { archive: '', ua: false, pages: '1' }, exportNow: false });
    });
    it('changes nothing when cancelled', async () => {
        const result = openPdfExportOptions('/a');
        document.querySelector('.pdf-options-ua').checked = true;
        button('modal.cancel').onClick();
        expect(await result).toBeNull();
        expect(invoke).not.toHaveBeenCalled();
        expect(loadPdfExportChoice('/a')).toEqual(PLAIN);
    });
});
