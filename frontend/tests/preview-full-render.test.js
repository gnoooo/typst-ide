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
