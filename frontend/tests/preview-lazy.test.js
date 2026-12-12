/**
 * tests/preview-lazy.test.js
 *  Lazy (virtualized) preview pipeline.
 *
 *  A compile (`render_preview`) only returns the layout of the document (page
 *  hashes and sizes). Each preview lays out sized placeholders and fetches the
 *  SVG of the pages it shows whose hash changed (`preview_pages`). The
 *  external preview window receives the layout only and fetches its own pages.
 *
 *  jsdom has no IntersectionObserver: every page counts as visible there.
 */
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { JSDOM } from 'jsdom';

const H = (c) => c.repeat(32);
const A4 = [595.28, 841.89];

/** Mocked `render_preview` result for the given page hashes. */
function layoutOf(hashes) {
  return {
    page_hashes: hashes,
    page_sizes: hashes.map(() => A4),
    jump_pos: null,
    timings: null,
  };
}

const svgFor = (hash) => `<svg viewBox="0 0 595 842" data-h="${hash}"></svg>`;

let dom;
let invoke;
let emit;
let preview;
let external;
let listeners;
let nextLayout;

function installDom() {
  dom = new JSDOM('<!doctype html><html><body></body></html>', { url: 'http://localhost/' });
  globalThis.window = dom.window;
  globalThis.document = dom.window.document;
  globalThis.localStorage = dom.window.localStorage;
}

/** Fresh modules + Tauri mocks; `render_preview` returns `nextLayout`. */
async function setup() {
  installDom();
  nextLayout = layoutOf([H('a')]);
  invoke = vi.fn(async (cmd, args) => {
    if (cmd === 'render_preview') return nextLayout;
    if (cmd === 'preview_pages') {
      return args.pages.map(({ index, hash }) => ({ index, hash, svg: svgFor(hash) }));
    }
    if (cmd === 'preview_jump') return { page: 1, x: 10, y: 20 };
    if (cmd === 'ensure_preview_window') return true;
    if (cmd === 'preview_window_status') return false;
    return null;
  });
  emit = vi.fn(async () => {});
  listeners = {};
  dom.window.__TAURI__ = {
    core: { invoke },
    event: {
      emit,
      listen: vi.fn(async (name, cb) => {
        listeners[name] = cb;
        return () => {};
      }),
    },
  };
  vi.resetModules();
  external = await import('../src/js/external-preview.js');
  preview = await import('../src/js/preview.js');
}

const calls = (cmd) => invoke.mock.calls.filter(([c]) => c === cmd).map(([, args]) => args);

function startPreview(frame = document.createElement('iframe'), previewEl = document.createElement('div')) {
  preview.initPreview({
    getSource: () => 'Hello world',
    onChange: () => {},
    preview: previewEl,
    frame,
  });
}

beforeEach(() => {
  delete globalThis.window;
});

describe('external preview window', () => {
  it('forwards only the layout, never SVG', async () => {
    await setup();
    await external.setExternalPreview(true);
    startPreview();

    await vi.waitFor(() => expect(emit).toHaveBeenCalledTimes(1));
    const [name, payload] = emit.mock.calls[0];
    expect(name).toBe('preview:update');
    expect(payload).toEqual({ pageHashes: [H('a')], pageSizes: [A4], jumpPos: null });
    expect(calls('preview_pages')).toHaveLength(0);
  });

  it('prerenders the pages the preview window reported as visible', async () => {
    await setup();
    await external.setExternalPreview(true);
    startPreview();
    await vi.waitFor(() => expect(calls('render_preview')).toHaveLength(1));
    expect(calls('render_preview')[0].prerender).toEqual([]);

    listeners['preview:visible']({ payload: { pages: [3, 4] } });
    preview.forceCompile();
    await vi.waitFor(() => expect(calls('render_preview')).toHaveLength(2));
    expect(calls('render_preview')[1].prerender).toEqual([3, 4]);
  });
});

describe('lazy page rendering', () => {
  /** Iframe attached to the document (jsdom gives it a contentDocument). */
  async function harness() {
    await setup();
    globalThis.requestAnimationFrame = (cb) => { cb(); return 0; };
    URL.createObjectURL = vi.fn(() => 'blob:preview-test');
    URL.revokeObjectURL = vi.fn();
    const frame = document.createElement('iframe');
    const previewEl = document.createElement('div');
    document.body.append(frame, previewEl);
    // jsdom would navigate to the blob URL and drop the document body; the
    // tests keep the initial about:blank document and fire `load` themselves.
    Object.defineProperty(frame, 'src', { configurable: true, get: () => '', set: () => {} });
    return { frame, previewEl };
  }

  /** Runs one render, completing the first-load navigation jsdom never does. */
  async function render(frame, previewEl, hashes) {
    const done = preview.renderUpdate(frame, previewEl, {
      pageHashes: hashes,
      pageSizes: hashes.map(() => A4),
    });
    await new Promise((r) => setTimeout(r, 0));
    frame.dispatchEvent(new dom.window.Event('load'));
    await done;
    // Let the page fetch triggered by the layout finish.
    await vi.waitFor(() => {
      const divs = frame.contentDocument.querySelectorAll('.page');
      expect([...divs].map((d) => d.querySelector('svg')?.dataset.h)).toEqual(hashes);
    });
    return [...frame.contentDocument.querySelectorAll('.page')];
  }

  it('lays out sized placeholders and fetches only changed pages', async () => {
    const { frame, previewEl } = await harness();

    const divs = await render(frame, previewEl, [H('a'), H('b'), H('c')]);
    expect(divs).toHaveLength(3);
    expect(divs[0].style.width).toBe('595.28pt');
    expect(divs[0].style.height).toBe('841.89pt');
    expect(calls('preview_pages').at(-1).pages.map((p) => p.index)).toEqual([0, 1, 2]);

    // Only page 1 changed: only page 1 is fetched, the others keep their DOM.
    const kept = divs[0].firstChild;
    await render(frame, previewEl, [H('a'), H('d'), H('c')]);
    expect(calls('preview_pages').at(-1).pages).toEqual([{ index: 1, hash: H('d') }]);
    expect(frame.contentDocument.querySelector('.page').firstChild).toBe(kept);
  });

  it('adds and removes trailing pages without refetching the others', async () => {
    const { frame, previewEl } = await harness();
    await render(frame, previewEl, [H('a'), H('b')]);

    await render(frame, previewEl, [H('a'), H('b'), H('e')]);
    expect(calls('preview_pages').at(-1).pages).toEqual([{ index: 2, hash: H('e') }]);

    const fetches = calls('preview_pages').length;
    const divs = await render(frame, previewEl, [H('a')]);
    expect(divs).toHaveLength(1);
    expect(calls('preview_pages')).toHaveLength(fetches);
  });

  it('ignores pages of a superseded layout', async () => {
    const { frame, previewEl } = await harness();
    await render(frame, previewEl, [H('a')]);
    // The backend answers with the hash of a newer compile than the one shown.
    invoke.mockImplementationOnce(async () => [{ index: 0, hash: H('z'), svg: svgFor(H('z')) }]);
    await render(frame, previewEl, [H('a')]);
    expect(frame.contentDocument.querySelector('svg').dataset.h).toBe(H('a'));
  });

  it('navigates the iframe only once for concurrent first renders', async () => {
    const { frame, previewEl } = await harness();
    const layout = { pageHashes: [H('a')], pageSizes: [A4] };
    const first = preview.renderUpdate(frame, previewEl, layout);
    const second = preview.renderUpdate(frame, previewEl, layout);
    await new Promise((r) => setTimeout(r, 0));
    expect(URL.createObjectURL).toHaveBeenCalledTimes(1);
    frame.dispatchEvent(new dom.window.Event('load'));
    await first;
    await second;
    expect(URL.createObjectURL).toHaveBeenCalledTimes(1);
  });
});

describe('adaptive debounce', () => {
  it('follows the document size before the first compile', async () => {
    await setup();
    expect(preview.adaptiveDebounce(1_000)).toBe(100);
    expect(preview.adaptiveDebounce(1_000_000)).toBe(500);
    expect(preview.adaptiveThrottleGap(1_000_000)).toBe(400);
  });

  it('follows the measured compile cost afterwards, within bounds', async () => {
    await setup();
    expect(preview.adaptiveDebounce(1_000_000, 230)).toBe(230);
    expect(preview.adaptiveDebounce(1_000_000, 20)).toBe(100);
    expect(preview.adaptiveDebounce(1_000, 3_000)).toBe(500);
    expect(preview.adaptiveThrottleGap(1_000_000, 230)).toBe(115);
    expect(preview.adaptiveThrottleGap(1_000_000, 3_000)).toBe(400);
  });
});

describe('scrollToJumpPos', () => {
  /** Iframe document with 3 pages of 1000 px, a 600 px viewport. */
  async function frameWithPages() {
    await setup();
    const frame = document.createElement('iframe');
    document.body.append(frame);
    const doc = frame.contentDocument;
    for (let i = 0; i < 3; i++) {
      const div = doc.createElement('div');
      div.className = 'page';
      div.style.height = '750pt'; // 1000 px
      // Layout jsdom does not do: pages stacked every 1000 px.
      div.getBoundingClientRect = () => ({ top: i * 1000 - doc.documentElement.scrollTop, height: 1000 });
      // What WebKitGTK reports under a 150 % native webview zoom: offsetTop
      // scaled by that zoom. The jump must not rely on it.
      Object.defineProperty(div, 'offsetTop', { get: () => i * 1500 });
      doc.body.append(div);
    }
    Object.defineProperty(doc.documentElement, 'clientHeight', { get: () => 600 });
    return { frame, docEl: doc.documentElement };
  }
  const PT = 72 / 96; // y in pt for 1 px

  it('brings an off-screen position around the middle of the viewport', async () => {
    const { frame, docEl } = await frameWithPages();
    expect(preview.scrollToJumpPos(frame, document.body, { page: 2, x: 0, y: 500 * PT })).toBe(true);
    expect(docEl.scrollTop).toBe(1500 - 240);
  });

  it('does not move while the position stays comfortably visible', async () => {
    const { frame, docEl } = await frameWithPages();
    docEl.scrollTop = 1000;
    // 300 px into a 600 px viewport: inside the comfort band.
    expect(preview.scrollToJumpPos(frame, document.body, { page: 2, x: 0, y: 300 * PT })).toBe(false);
    expect(docEl.scrollTop).toBe(1000);
    // Below 70 % of the viewport: scrolls back near the middle.
    expect(preview.scrollToJumpPos(frame, document.body, { page: 2, x: 0, y: 440 * PT })).toBe(true);
    expect(docEl.scrollTop).toBe(1440 - 240);
    // Above 30 %: scrolls too.
    expect(preview.scrollToJumpPos(frame, document.body, { page: 2, x: 0, y: 300 * PT })).toBe(true);
    expect(docEl.scrollTop).toBe(1300 - 240);
  });

  it('always scrolls when forced (first load, zoom)', async () => {
    const { frame, docEl } = await frameWithPages();
    docEl.scrollTop = 1000;
    expect(preview.scrollToJumpPos(frame, document.body, { page: 2, x: 0, y: 300 * PT }, { force: true })).toBe(true);
    expect(docEl.scrollTop).toBe(1300 - 240);
  });
});

describe('compile scheduling while typing', () => {
  it('keeps compiling during continuous typing instead of waiting for a pause', async () => {
    await setup();
    // External window mode: compiles forward the layout, no iframe to load.
    await external.setExternalPreview(true);
    let change = null;
    preview.initPreview({
      getSource: () => 'Hello world',
      onChange: (cb) => { change = cb; },
      preview: document.createElement('div'),
      frame: document.createElement('iframe'),
      debounceMs: 200,
    });
    await vi.waitFor(() => expect(calls('render_preview')).toHaveLength(1));

    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance', 'Date'] });
    try {
      // One keystroke every 100 ms for 3 s: a plain 200 ms debounce would
      // never fire before the end.
      for (let t = 0; t < 3000; t += 100) {
        change();
        await vi.advanceTimersByTimeAsync(100);
      }
      const during = calls('render_preview').length - 1;
      expect(during).toBeGreaterThanOrEqual(3);
      expect(during).toBeLessThanOrEqual(6);
    } finally {
      vi.useRealTimers();
    }
  });

  it('max wait scales with the debounce', async () => {
    await setup();
    expect(preview.maxCompileWait(100)).toBe(400);
    expect(preview.maxCompileWait(230)).toBe(690);
    expect(preview.maxCompileWait(500)).toBe(1500);
  });
});

describe('cursor follow without compiling', () => {
  async function started() {
    await setup();
    await external.setExternalPreview(true);
    const hooks = {};
    preview.initPreview({
      getSource: () => 'Hello world',
      getCursor: () => ({ lineNumber: 1, column: 3 }),
      onChange: (cb) => { hooks.change = cb; },
      onCursorChange: (cb) => { hooks.cursor = cb; },
      preview: document.createElement('div'),
      frame: document.createElement('iframe'),
      debounceMs: 200,
    });
    await vi.waitFor(() => expect(calls('render_preview')).toHaveLength(1));
    await vi.waitFor(() => expect(emit).toHaveBeenCalled());
    return hooks;
  }
  const jumpsEmitted = () => emit.mock.calls.filter(([name]) => name === 'preview:jump');

  it('scrolls to a cursor moved without an edit, without compiling', async () => {
    const hooks = await started();
    hooks.cursor();
    await vi.waitFor(() => expect(jumpsEmitted()).toHaveLength(1));
    expect(calls('preview_jump')[0]).toEqual({ cursor: { lineNumber: 1, column: 3 }, path: null });
    expect(jumpsEmitted()[0][1]).toEqual({ jumpPos: { page: 1, x: 10, y: 20 } });
    expect(calls('render_preview')).toHaveLength(1);
  });

  it('leaves the jump to the coming compile after an edit', async () => {
    const hooks = await started();
    hooks.change();
    hooks.cursor();
    await new Promise((r) => setTimeout(r, 150));
    expect(calls('preview_jump')).toHaveLength(0);
    // Once that compile has read the source, moves are followed again.
    await vi.waitFor(() => expect(calls('render_preview')).toHaveLength(2));
    hooks.cursor();
    await vi.waitFor(() => expect(calls('preview_jump')).toHaveLength(1));
  });
});

describe('warnings', () => {
  const WARNING = { severity: 'warning', message: 'unknown font family: xyz', path: 'main.typ', line: 1, column: 2 };
  const ERROR = { severity: 'error', message: 'unknown variable: nope', path: 'main.typ', line: 2, column: 7 };

  async function compileWith(respond) {
    await setup();
    await external.setExternalPreview(true);
    const seen = { diagnostics: [], success: [], error: [] };
    invoke.mockImplementation(async (cmd) => {
      if (cmd === 'render_preview') return respond();
      return null;
    });
    preview.initPreview({
      getSource: () => 'Hello',
      onChange: () => {},
      preview: document.createElement('div'),
      frame: document.createElement('iframe'),
      onDiagnostics: (d) => seen.diagnostics.push(d),
      onSuccess: (w) => seen.success.push(w),
      onError: (d, msg) => seen.error.push({ d, msg }),
    });
    await vi.waitFor(() => expect(calls('render_preview')).toHaveLength(1));
    await vi.waitFor(() => expect(seen.success.length + seen.error.length).toBe(1));
    return seen;
  }

  it('marks the warnings of a successful compile and passes them on', async () => {
    const seen = await compileWith(async () => ({ ...layoutOf([H('a')]), warnings: [WARNING] }));
    expect(seen.diagnostics).toEqual([[WARNING]]);
    expect(seen.success).toEqual([[WARNING]]);
  });

  it('accepts a result without warnings', async () => {
    const seen = await compileWith(async () => layoutOf([H('a')]));
    expect(seen.diagnostics).toEqual([[]]);
    expect(seen.success).toEqual([[]]);
  });

  it('names only the errors of a failed compile, and marks both', async () => {
    const seen = await compileWith(async () => { throw [ERROR, WARNING]; });
    expect(seen.diagnostics).toEqual([[ERROR, WARNING]]);
    expect(seen.error[0].msg).toContain('unknown variable');
    expect(seen.error[0].msg).not.toContain('unknown font');
  });
});
