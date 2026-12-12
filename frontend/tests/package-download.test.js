import { describe, it, expect, vi, beforeEach } from 'vitest';
import { JSDOM } from 'jsdom';

const dom = new JSDOM(`<!doctype html><body><div id="toast-container"></div></body>`, { url: 'http://localhost/' });
globalThis.window = dom.window;
globalThis.document = dom.window.document;

vi.mock('../src/i18n/index.js', () => ({ t: (k, p) => (p ? `${k}:${JSON.stringify(p)}` : k) }));

const { handleDownloadEvent, progressText, formatBytes } = await import('../src/js/package-download.js');
const PKG = '@preview/cetz:0.3.4';
const toasts = () => [...document.querySelectorAll('#toast-container .toast')];

describe('package download progress', () => {
    beforeEach(() => {
        vi.useFakeTimers();
        handleDownloadEvent({ package: PKG, state: 'done' });
        handleDownloadEvent({ package: '@preview/other:1.0.0', state: 'done' });
        vi.runAllTimers();
        document.getElementById('toast-container').innerHTML = '';
    });

    it('shows one toast per download, updated in place, removed at the end', () => {
        handleDownloadEvent({ package: PKG, state: 'started' });
        expect(toasts()).toHaveLength(1);
        expect(toasts()[0].textContent).toBe(`packages.download_started:${JSON.stringify({ package: PKG })}`);
        expect(toasts()[0].getAttribute('role')).toBe('status');

        handleDownloadEvent({ package: PKG, state: 'progress', received: 50, total: 200 });
        expect(toasts()).toHaveLength(1);
        expect(toasts()[0].textContent).toContain('"percent":25');

        // The toast stays however long the download takes.
        vi.advanceTimersByTime(60_000);
        expect(toasts()).toHaveLength(1);

        handleDownloadEvent({ package: PKG, state: 'done' });
        vi.runAllTimers();
        expect(toasts()).toHaveLength(0);
    });

    it('closes the toast of a failed download too', () => {
        handleDownloadEvent({ package: PKG, state: 'started' });
        handleDownloadEvent({ package: PKG, state: 'failed' });
        vi.runAllTimers();
        expect(toasts()).toHaveLength(0);
    });

    it('keeps the downloads of two packages apart', () => {
        handleDownloadEvent({ package: PKG, state: 'started' });
        handleDownloadEvent({ package: '@preview/other:1.0.0', state: 'started' });
        expect(toasts()).toHaveLength(2);
        handleDownloadEvent({ package: PKG, state: 'done' });
        vi.runAllTimers();
        expect(toasts()).toHaveLength(1);
        expect(toasts()[0].textContent).toContain('other');
    });

    it('ignores events of unknown downloads', () => {
        handleDownloadEvent({ package: PKG, state: 'progress', received: 1, total: 2 });
        handleDownloadEvent({ state: 'started' });
        expect(toasts()).toHaveLength(0);
    });

    it('shows the size when the server gave no length', () => {
        expect(progressText(PKG, 3 * 1024 * 1024, null)).toContain('"size":"3.0 MB"');
        expect(progressText(PKG, 300, 0)).toContain('"size":"1 KB"');
        expect(formatBytes(340 * 1024)).toBe('340 KB');
        expect(progressText(PKG, 300, 200)).toContain('"percent":100');
    });
});
