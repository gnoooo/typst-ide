/**
 * tests/preview-full-render.test.js
 *  Regression tests for the full-render flag of the preview compile pipeline.
 *
 *  The Rust backend only sends the pages whose hash changed since the previous
 *  successful compile. A preview target that starts from an empty DOM (new or
 *  reloaded external preview window, embedded preview restored after using the
 *  external one) therefore needs to ask for a full payload. These tests drive
 *  `preview.js` with a mocked Tauri IPC layer and assert the `full` argument
 *  sent to `render_preview`.
 *
 *  The external preview mode is used as the render target so the module takes
 *  the event-forwarding branch instead of touching an iframe DOM.
 */
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { JSDOM } from 'jsdom';

/** A minimal valid preview payload returned by the mocked backend. */
const RESULT = {
  pages: [{ index: 0, svg: '<svg viewBox="0 0 595 842"></svg>', hash: 'a'.repeat(32) }],
  page_hashes: ['a'.repeat(32)],
  jump_pos: null,
  timings: null,
};

let dom;
let invoke;
let emit;
let preview;
let external;
let renderCalls;
/** Tauri event listeners registered by the module under test, by event name. */
let listeners;

function installDom() {
  dom = new JSDOM('<!doctype html><html><body></body></html>', { url: 'http://localhost/' });
  globalThis.window = dom.window;
  globalThis.document = dom.window.document;
  globalThis.localStorage = dom.window.localStorage;
}

/**
 * Imports fresh copies of preview.js / external-preview.js (module state is
 * global to the module instance) and turns the external preview mode on so
 * compiles take the `preview:update` event branch.
 */
async function setup() {
  installDom();
  invoke = vi.fn(async (cmd) => {
    if (cmd === 'render_preview') return RESULT;
    if (cmd === 'ensure_preview_window') return true;
    return null;
  });
  emit = vi.fn(async () => {});
  dom.window.__TAURI__ = {
    core: { invoke },
    event: { emit, listen: vi.fn(async () => () => {}) },
  };

  vi.resetModules();
  external = await import('../src/js/external-preview.js');
  preview = await import('../src/js/preview.js');

  renderCalls = () =>
    invoke.mock.calls
      .filter(([cmd]) => cmd === 'render_preview')
      .map(([, args]) => args);

  await external.setExternalPreview(true);
  expect(external.isExternalPreviewActive()).toBe(true);
}

/** Starts the preview on the given source with the mocked render target. */
function startPreview(getSource = () => 'Hello world') {
  preview.initPreview({
    getSource,
    onChange: () => {},
    preview: document.createElement('div'),
    frame: document.createElement('iframe'),
  });
}

/** Waits until at least `count` compiles were requested and finished. */
async function waitForCompiles(count) {
  await vi.waitFor(() => expect(renderCalls().length).toBeGreaterThanOrEqual(count));
  // Each successful compile (or error) emits exactly one preview:update event.
  await vi.waitFor(() => expect(emit).toHaveBeenCalledTimes(count));
}

beforeEach(() => {
  delete globalThis.window;
});

describe('preview full-render flag', () => {
  it('sends a full payload on the first compile after initPreview', async () => {
    await setup();
    startPreview();

    await waitForCompiles(1);
    expect(renderCalls()[0].full).toBe(true);

    // Once the full payload was delivered, ordinary compiles go back to diffing.
    preview.forceCompile();
    await waitForCompiles(2);
    expect(renderCalls()[1].full).toBe(false);
  });

  it('sends a full payload again when forceCompile({ full: true }) is requested', async () => {
    await setup();
    startPreview();
    await waitForCompiles(1);

    preview.forceCompile({ full: true });
    await waitForCompiles(2);
    expect(renderCalls()[1].full).toBe(true);

    // ...and the following ordinary compile is a diff again.
    preview.forceCompile();
    await waitForCompiles(3);
    expect(renderCalls()[2].full).toBe(false);
  });

  it('keeps the full request when a compile fails, then clears it on success', async () => {
    await setup();
    let failNext = true;
    invoke.mockImplementation(async (cmd) => {
      if (cmd === 'render_preview') {
        if (failNext) {
          failNext = false;
          throw new Error('compile failed');
        }
        return RESULT;
      }
      if (cmd === 'ensure_preview_window') return true;
      return null;
    });

    startPreview();
    // The first compile fails; the error path must not clear the flag.
    await waitForCompiles(1);
    expect(renderCalls()[0].full).toBe(true);

    preview.forceCompile();
    await waitForCompiles(2);
    expect(renderCalls()[1].full).toBe(true);

    // The successful retry delivered a full payload, so diffing resumes.
    preview.forceCompile();
    await waitForCompiles(3);
    expect(renderCalls()[2].full).toBe(false);
  });

  it('does not lose a full request coalesced with an in-flight compile', async () => {
    await setup();

    // Hold the first compile open until we request the full one.
    let release;
    const gate = new Promise((resolve) => { release = resolve; });
    let first = true;
    invoke.mockImplementation(async (cmd) => {
      if (cmd === 'render_preview') {
        if (first) {
          first = false;
          await gate;
        }
        return RESULT;
      }
      if (cmd === 'ensure_preview_window') return true;
      return null;
    });

    startPreview();
    await vi.waitFor(() => expect(renderCalls().length).toBe(1));
    expect(renderCalls()[0].full).toBe(true);

    // A full request arrives while the first compile is still in flight: the
    // flag must survive the in-flight compile's completion and drive the
    // coalesced pending run.
    preview.forceCompile({ full: true });
    release();

    await waitForCompiles(2);
    expect(renderCalls()[1].full).toBe(true);
  });
});

/**
 * Sets up the DOM/IPC mocks and imports fresh module instances, capturing the
 * Tauri event listeners so tests can simulate events emitted by the preview
 * window. Unlike `setup()`, the external preview mode is left OFF: each test
 * turns it on explicitly through `setExternalPreview`.
 */
async function setupEventBridge() {
  installDom();
  invoke = vi.fn(async (cmd) => {
    if (cmd === 'render_preview') return RESULT;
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

  renderCalls = () =>
    invoke.mock.calls
      .filter(([cmd]) => cmd === 'render_preview')
      .map(([, args]) => args);
}

describe('external preview mode requests a full render', () => {
  it('notifies the state-change callback on toggle, ready and close', async () => {
    await setupEventBridge();
    const onStateChange = vi.fn();
    external.initExternalPreview(onStateChange);

    await external.setExternalPreview(true);
    expect(onStateChange).toHaveBeenLastCalledWith(true);

    // A preview window load/reload announces readiness. Its DOM starts empty,
    // so the main window must be told to render every page again.
    listeners['preview:ready']({});
    expect(onStateChange).toHaveBeenCalledTimes(2);
    expect(onStateChange).toHaveBeenLastCalledWith(true);

    // Closing the window restores the embedded pane, which missed every update
    // emitted while the external window was the render target.
    listeners['preview-window-closed']({});
    expect(onStateChange).toHaveBeenLastCalledWith(false);
  });

  it('sends every page again when the preview window signals ready', async () => {
    await setupEventBridge();
    // Same wiring as main.js: a render-target change refreshes it fully.
    external.initExternalPreview(() => preview.forceCompile({ full: true }));
    await external.setExternalPreview(true);

    startPreview();
    await waitForCompiles(1);
    expect(renderCalls()[0].full).toBe(true);

    // Simulate a reload of the preview window (Ctrl+R): its DOM is empty.
    listeners['preview:ready']({});
    await waitForCompiles(2);
    expect(renderCalls()[1].full).toBe(true);
  });
});

describe('preview renders are serialized', () => {
  /**
   * Installs a DOM + IPC mock and imports a fresh preview.js, returning an
   * iframe attached to the document (its `contentDocument.body` must exist for
   * the incremental path) plus the URL stubs.
   */
  async function setupRenderHarness() {
    installDom();
    dom.window.__TAURI__ = {
      core: { invoke: vi.fn(async () => RESULT) },
      event: { emit: vi.fn(async () => {}), listen: vi.fn(async () => () => {}) },
    };
    // jsdom does not load iframe URLs: the test dispatches the load event
    // itself. `loadHtml` also schedules a rAF on load.
    globalThis.requestAnimationFrame = (cb) => { cb(); return 0; };
    const createObjectURL = vi.fn(() => 'blob:preview-test');
    const originalCreate = URL.createObjectURL;
    const originalRevoke = URL.revokeObjectURL;
    URL.createObjectURL = createObjectURL;
    URL.revokeObjectURL = vi.fn();

    vi.resetModules();
    preview = await import('../src/js/preview.js');

    const frame = document.createElement('iframe');
    const previewEl = document.createElement('div');
    document.body.append(frame, previewEl);

    return {
      frame,
      previewEl,
      createObjectURL,
      restore: () => {
        URL.createObjectURL = originalCreate;
        URL.revokeObjectURL = originalRevoke;
        delete globalThis.requestAnimationFrame;
      },
    };
  }

  it('does not let a second payload start a second iframe navigation', async () => {
    const { frame, previewEl, createObjectURL, restore } = await setupRenderHarness();
    const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
    try {
      const page = { index: 0, svg: RESULT.pages[0].svg, hash: RESULT.pages[0].hash };
      const first = preview.renderUpdate(frame, previewEl, [page.hash], [page]);
      // A second payload arrives while the first iframe load is still pending
      // (e.g. a diff compile right after the preview window reloaded). Without
      // serialization it would navigate the iframe again and the diff could
      // replace the full payload, leaving the fresh window blank/partial.
      const second = preview.renderUpdate(frame, previewEl, [page.hash], [page]);

      // Let the queued first render reach `loadHtml` and register its listener.
      await tick();
      expect(createObjectURL).toHaveBeenCalledTimes(1);

      // Finish the first navigation; only then may the second payload run.
      frame.dispatchEvent(new dom.window.Event('load'));
      await first;
      await tick();
      // jsdom cannot load blob URLs, so the second render may start another
      // navigation: complete it too.
      frame.dispatchEvent(new dom.window.Event('load'));
      await second;
    } finally {
      restore();
    }
  });
});
