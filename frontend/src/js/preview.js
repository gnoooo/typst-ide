/**
 * Preview
 *  Compiles Typst source and renders it into a preview iframe.
 *
 * The module has two roles:
 *  - main window: `initPreview(opts)` wires the editor to the compile pipeline
 *    and renders into the embedded pane, or when the external preview window
 *    is active (`isExternalPreviewActive()`), forwards the compiled pages to it
 *    via the `preview:update` event instead of writing the local DOM;
 *  - preview window: the exported render primitives (`renderUpdate`,
 *    `showPreviewError`, `setupPreviewClickHandler`, zoom helpers) are reused
 *    to draw pages received from the main window (`preview-window.js`).
 *
 * ## API
 * initPreview(opts)
 *  * opts.getSource() -> string: returns the current editor content
 *  * opts.onChange(cb) -> void: registers `cb` to be called whenever the source changes
 *  * opts.preview: HTMLElement container for the preview (used to show error messages)
 *  * opts.frame: HTMLIFrameElement where the compiled HTML should be written
 *  * opts.debounceMs: number of milliseconds to wait after a change before recompiling (default: adaptive)
 *
 * renderUpdate(frame, preview, pageHashes, changedPages, { jumpPos, autoFit, onZoomChange, onClickRegion }) -> Promise<void>
 *  * Writes `changedPages` into `frame` (Blob first load, then incremental hash updates)
 *
 * showPreviewError(preview, frame, message) -> void
 *  * Displays the given error message in the preview panel, hiding the iframe
 *
 * clearPreviewError(preview, frame) -> void
 *  * Clears any visible error and restores the iframe
 *
 * setupPreviewClickHandler(frame, onRegion) -> void
 *  * Maps preview clicks to `onRegion(page, x, y)`
 *
 * zoomPreviewIn/Out/Reset(frameEl?, previewEl?) -> void:
 *  * Adjust the zoom level of the preview iframe
 *
 * getPreviewZoom() -> number:
 *  * Returns the current zoom level as a percentage (e.g. 100)
 *
 * setPreviewZoom(value, frameEl?, previewEl?) -> void:
 *  * Sets the zoom level, clamped between 20 and 400
 */

const { invoke } = window.__TAURI__.core;
import { isExternalPreviewActive } from './external-preview.js';
import { getCurrentProject } from './project.js';

// ### Preview CSS (injected into the iframe on first load) #####################

function _extractPageHeightPx(svg) {
    const match = svg.match(/viewBox="\s*0\s+0\s+[\d.]+\s+([\d.]+)\s*"/);
    if (match) {
        const pt = parseFloat(match[1]);
        if (Number.isFinite(pt)) return Math.round(pt * 96 / 72);
    }
    return 1123;
}

function _buildPreviewCss(pageHeightPx) {
    return `
* { margin: 0; padding: 0; box-sizing: border-box; }
html { overflow-y: auto; }
body {
  background: #d8d8d8;
  display: flex;
  flex-direction: column;
  align-items: center;
  padding: 1.5rem;
  gap: 1.5rem;
}
.page {
  background: white;
  content-visibility: auto;
  contain-intrinsic-size: auto ${pageHeightPx}px;
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.12);
}
.page svg { display: block; cursor: pointer; }
`;
}

/**
 * Builds a full preview HTML document from an array of RenderedPage objects.
 * Used for the initial iframe load only.
 * @param {Array<{svg: string, hash: string}>} pages
 * @returns {string}
 */
function _buildPreviewHtml(pages) {
    const pageHeightPx = pages.length > 0 ? _extractPageHeightPx(pages[0].svg) : 1123;
    const body = pages.map(p => `<div class="page">${p.svg}\n</div>`).join('\n');
    return `<!DOCTYPE html>\n<html lang="en">\n<head>\n  <meta charset="UTF-8">\n  <style>${_buildPreviewCss(pageHeightPx)}</style>\n</head>\n<body>\n${body}\n</body>\n</html>`;
}

/** Max time spent writing SVG innerHTML before yielding to the event loop (ms). */
const DOM_WRITE_BUDGET_MS = 8;

/** Resolves on the next macrotask. Lets the event loop process input (Monaco
 * keystrokes share this thread) between chunks of preview DOM work. */
function _yieldToEventLoop() {
    return new Promise((resolve) => setTimeout(resolve, 0));
}

/**
 * Applies an incremental DOM update to the preview iframe.
 * `changedPages` contains only pages whose hash changed since the last compile,
 * each with its 0-based index. `pageHashes` is the ordered list of all page
 * hashes and drives adding/removing divs when the page count changes.
 *
 * The update is chunked: after every ~8ms of synchronous DOM work the event
 * loop gets a chance to run, so keyboard input is processed between pages
 * instead of freezing for the whole update (large documents have hundreds
 * of KB of SVG markup per page).
 *
 * @param {HTMLIFrameElement} frame
 * @param {Array<string>} pageHashes
 * @param {Array<{index: number, svg: string, hash: string}>} changedPages
 * @returns {Promise<void>}
 */
async function _applyIncrementalUpdate(frame, pageHashes, changedPages) {
    const doc = frame.contentDocument;
    if (!doc?.body) return;

    // Generation guard: if a new project was loaded while this chunked update
    // was yielding, abort and let the new preview take over.
    const generation = _frameGeneration;

    const existingDivs = Array.from(doc.querySelectorAll('.page'));
    let lastYield = performance.now();

    if (pageHashes.length !== existingDivs.length) {
        // Page count changed: the backend sends all pages; rebuild the body.
        doc.body.innerHTML = '';
        for (const { svg } of changedPages) {
            if (generation !== _frameGeneration) return;
            const div = doc.createElement('div');
            div.className = 'page';
            div.innerHTML = svg + '\n';
            doc.body.appendChild(div);
            const now = performance.now();
            if (now - lastYield > DOM_WRITE_BUDGET_MS) {
                await _yieldToEventLoop();
                lastYield = performance.now();
                if (generation !== _frameGeneration) return;
            }
        }
    } else {
        // Same page count: patch only the divs whose content changed.
        for (const { index, svg } of changedPages) {
            if (generation !== _frameGeneration) return;
            const div = existingDivs[index];
            if (div) {
                div.innerHTML = svg + '\n';
            }
            const now = performance.now();
            if (now - lastYield > DOM_WRITE_BUDGET_MS) {
                await _yieldToEventLoop();
                lastYield = performance.now();
                if (generation !== _frameGeneration) return;
            }
        }
    }

    _pageHashes = pageHashes;
}

// ### Web Worker for off-thread Blob creation ##################################
//
// Note: the former `preview-worker.js` (off-thread Blob creation above a size
// threshold) was removed. `initPreview()` only ever runs once, on an empty
// editor, and the 512 KB threshold was never reached in practice, so the
// worker was dead code. Blob creation from the HTML string on the main thread
// is cheap relative to the SVG rendering that precedes it.

// ### Adaptive debounce ########################################################

/** Base debounce in ms (small documents) */
const DEBOUNCE_MIN = 100;
/** Maximum debounce in ms (large documents) */
const DEBOUNCE_MAX = 500;
/** Characters threshold where debounce starts increasing */
const DEBOUNCE_THRESHOLD = 5_000;
/** Characters at which debounce reaches its max */
const DEBOUNCE_CEIL = 50_000;
/** Minimum gap between end of one compile and start of the next (ms, small docs) */
const THROTTLE_GAP_MIN = 100;
/** Maximum gap between end of one compile and start of the next (ms, large docs) */
const THROTTLE_GAP_MAX = 400;

/**
 * Returns a debounce delay that scales with document size
 *
 * Small docs (< 5k chars) = 100ms\
 * Large docs (50k+) = 500ms
 */
function adaptiveDebounce(charCount) {
    if (charCount <= DEBOUNCE_THRESHOLD) return DEBOUNCE_MIN;
    if (charCount >= DEBOUNCE_CEIL) return DEBOUNCE_MAX;
    const ratio = (charCount - DEBOUNCE_THRESHOLD) / (DEBOUNCE_CEIL - DEBOUNCE_THRESHOLD);
    return Math.round(DEBOUNCE_MIN + ratio * (DEBOUNCE_MAX - DEBOUNCE_MIN));
}

/**
 * Returns a compile-to-compile throttle gap that scales with document size.
 *
 * On large documents each compile cycle (compile + IPC + DOM write) is heavy;
 * a longer gap lets the webview stay responsive while typing continuously.
 * Small docs keep the short gap so the preview stays snappy.
 */
function adaptiveThrottleGap(charCount) {
    if (charCount <= DEBOUNCE_THRESHOLD) return THROTTLE_GAP_MIN;
    if (charCount >= DEBOUNCE_CEIL) return THROTTLE_GAP_MAX;
    const ratio = (charCount - DEBOUNCE_THRESHOLD) / (DEBOUNCE_CEIL - DEBOUNCE_THRESHOLD);
    return Math.round(THROTTLE_GAP_MIN + ratio * (THROTTLE_GAP_MAX - THROTTLE_GAP_MIN));
}

/**
 * Initialises the preview panel
 * Stores opts so that forceCompile() can be called from outside without arguments
 *
 * @param {object} opts
 * @param {() => string}      opts.getSource      Current editor content
 * @param {(cb) => void}      opts.onChange       Called on every editor change
 * @param {HTMLElement}       opts.preview
 * @param {HTMLIFrameElement} opts.frame
 * @param {number}            [opts.debounceMs]   Base debounce (default: adaptive)
 * @param {function}          [opts.onDiagnostics] Monaco marker callback
 * @param {function}          [opts.getCursor]    Returns Monaco cursor position
 * @param {boolean}           [opts.autoFit=true] Fit zoom on first render
 * @param {function}          [opts.onZoomChange] Called after zoom changes
 * @param {function}          [opts.getSourceLength] Returns char count without full serialization
 * @param {function}          [opts.onSuccess]    Called after a successful compile
 * @param {function}          [opts.onError]      Called with (diagnostics, message) on error
 * @param {function}          [opts.onClickRegion] Called with ({ line, column }) when user clicks a text region
 */
export function initPreview(opts) {
    _opts = opts;
    _frameInitialized = false;
    _clickHandlerSetup = false;
    _pageHashes = [];
    _frameGeneration++;
    // Reset the scheduler flags too: if a previous `_runCompile` ever
    // got stuck (e.g. `loadHtml` hung because the Blob worker failed),
    // `_compileRunning` would stay `true` forever and block all future
    // compiles. Since `initPreview` is the only place that re-arms the
    // scheduler, doing it here fully resets the state.
    _compileRunning = false;
    _pendingRun = false;
    _debounceTimer = undefined;
    _lastCompileEnd = 0;
    // A fresh preview starts from an empty DOM (new document, project change,
    // or a full window reload): the next compile must send every page, not
    // only the pages that changed since the previous, pre-reload compile.
    _needsFullRender = true;
    _fullRenderVersion++;
    const { onChange, debounceMs } = opts;

    onChange(() => {
        const autoCompile = document.getElementById('auto-compile');
        if (autoCompile && !autoCompile.checked) return;
        clearTimeout(_debounceTimer);
        // Use explicit debounceMs if provided, otherwise adapt to document size
        // getSourceLength() avoids a full getValue() serialization for the length
        const delay = debounceMs ?? adaptiveDebounce(
            opts.getSourceLength ? opts.getSourceLength() : (_lastSourceLength ?? 0)
        );
        _debounceTimer = setTimeout(scheduleCompile, delay);
    });

    scheduleCompile();

    // Recompile when the window regains focus: files imported by the document
    // (images, modules…) may have been rewritten externally without any editor
    // change; the world's staleness check picks those up on the next compile.
    // Mirrors the focus handler of file-sync.js.
    window.addEventListener('focus', () => {
        const autoCompile = document.getElementById('auto-compile');
        if (autoCompile && !autoCompile.checked) return;
        scheduleCompile();
    });

    // Auto-fit preview zoom to pane width when the pane is resized.
    // A debounce prevents loops when zoom changes slightly affect the pane width.
    // A 20px threshold filters out scrollbar-width changes (~15px) from zoom-induced scrollbar toggling.
    if (window.ResizeObserver) {
        let fitTimer;
        let lastFitWidth = 0;
        const fitObserver = new ResizeObserver((entries) => {
            const entry = entries[0];
            const width = entry.contentBoxSize?.[0]?.inlineSize ?? entry.contentRect?.width;
            if (width && Math.abs(width - lastFitWidth) < 20) return;
            lastFitWidth = width;
            clearTimeout(fitTimer);
            fitTimer = setTimeout(() => {
                if (_frameInitialized) {
                    fitPreviewToWidth(opts.preview, opts.frame);
                    opts.onZoomChange?.();
                }
            }, 300);
        });
        fitObserver.observe(opts.preview);
    }
}

/**
 * Schedules an immediate compile, bypassing the debounce
 * Safe to call at any time, deduplicated if a compile is already running
 *
 * @param {object} [options]
 * @param {boolean} [options.full] request every page instead of only the pages
 *  changed since the previous compile. Used when the render target starts from
 *  an empty DOM (external preview window opened or reloaded, embedded preview
 *  restored after the external one).
 */
export function forceCompile(options = {}) {
    if (options?.full) {
        // The flag survives until a compile succeeds, so a full request that
        // coalesces with an in-flight compile is still honoured by the next one.
        _needsFullRender = true;
        _fullRenderVersion++;
    }
    scheduleCompile();
}

// ### Module state #############################################################

/** Stored options from initPreview */
let _opts = null;

/** Whether a compile is currently in flight */
let _compileRunning = false;

/**
 * Whether the next compile must return every page instead of only the pages
 * changed since the previous successful compile.
 *
 * The backend diffs pages against a process-global baseline and only sends the
 * changed ones. A preview target that starts from an empty DOM (new or reloaded
 * external window, embedded preview restored after using the external one, full
 * window reload) would then stay blank or miss pages, so such compiles must ask
 * for a full payload. Set on `initPreview()` and by `forceCompile({ full: true })`,
 * cleared only after a compile that successfully delivered the full payload.
 */
let _needsFullRender = true;

/**
 * Bumped every time a full render is requested. `_doCompile` captures it before
 * awaiting the IPC call and only clears `_needsFullRender` when no new full
 * request arrived meanwhile, so a full request coalesced into a pending run is
 * never lost.
 */
let _fullRenderVersion = 0;

/**
 * Whether a new compile request arrived while one was in flight\
 * All intermediate requests collapse into a single re-run, only the latest\
 * source is compiled, preventing CPU pile-ups on fast typing
 */
let _pendingRun = false;

/** Cached source length for adaptive debounce (avoids getValue on every keystroke) */
let _lastSourceLength = 0;

/**
 * True once the iframe has been loaded at least once via Blob URL\
 * After that, all subsequent updates go through direct DOM injection\
 * (no frame.src change = no navigation = no scroll reset)\
 * Reset to false when initPreview() is called (project change)\
 */
let _frameInitialized = false;

/** @type {ReturnType<typeof setTimeout>|undefined} */
let _debounceTimer;

/** Timestamp of the last compile completion (for throttle gap) */
let _lastCompileEnd = 0;

// ### Compile scheduler ########################################################

function scheduleCompile() {
    if (_compileRunning) {
        _pendingRun = true;
        return;
    }
    _runCompile();
}

async function _runCompile() {
    if (!_opts) return;

    // If a compile is already in flight, coalesce into a single pending
    // run. The throttled `_runCompile` reschedules itself via
    // `setTimeout` (in the throttle branch and in the `finally` below)
    // without ever checking whether a compile is running, so without this
    // gate two calls could end up running `_doCompile` concurrently.
    if (_compileRunning) {
        _pendingRun = true;
        return;
    }

    // Enforce a minimum gap between compiles so Monaco can breathe
    const gap = adaptiveThrottleGap(_lastSourceLength ?? 0);
    const sinceLast = performance.now() - _lastCompileEnd;
    if (_lastCompileEnd > 0 && sinceLast < gap) {
        setTimeout(_runCompile, gap - sinceLast);
        return;
    }

    _compileRunning = true;
    _pendingRun = false;
    const { getSource, preview, frame, onDiagnostics, getCursor, onZoomChange, onSuccess, onError } = _opts;

    // No yield needed: the debounce (100-500ms) already ensures Monaco has processed all keystrokes before we reach here.
    // Adding a requestAnimationFrame+setTimeout here was firing between GTK IME key events (e.g. between Shift keydown and a letter keydown),
    // corrupting WebKitGTK's input method state and causing the first Shift+Letter after a selection to be silently dropped
    const source = getSource();
    _lastSourceLength = source.length;
    try {
        await _doCompile(source, preview, frame, onDiagnostics, getCursor, onZoomChange, onSuccess, onError);
    } finally {
        _compileRunning = false;
        _lastCompileEnd = performance.now();
        if (_pendingRun) {
            _pendingRun = false;
            // Yield a frame so Monaco can render buffered keystrokes before next compile
            setTimeout(_runCompile, 0);
        }
    }
}

/**
 * Bumped by `showPreviewError`. A successful payload queued *before* an error
 * must not clear it when it finally renders (the preview window receives
 * updates without awaiting the previous render).
 */
let _errorVersion = 0;

/**
 * Shows an error message in the preview panel
 * @param {HTMLElement} preview
 * @param {HTMLIFrameElement} frame
 * @param {string} message
 */
export function showPreviewError(preview, frame, message) {
    _errorVersion++;
    frame.style.display = 'none';
    preview.querySelector('.error')?.remove();
    const div = document.createElement('div');
    div.className = 'error';
    div.textContent = message;
    preview.appendChild(div);
}

/**
 * Clears any visible error and restores the iframe
 * @param {HTMLElement} preview
 * @param {HTMLIFrameElement} frame
 */
export function clearPreviewError(preview, frame) {
    preview.querySelector('.error')?.remove();
    frame.style.display = '';
}

/**
 * Compiles `source` and writes the result into `frame`
 * Stale results (superseded by a newer call) are silently dropped
 * @param {string} source
 * @param {HTMLElement} preview
 * @param {HTMLIFrameElement} frame
 */
let previewZoom = 100;
let _lastJumpPos = null;
/** Active blob URL for the initial iframe load, revoked on first replace */
let _currentBlobUrl = null;
/** Page hashes from the last successful compile, used for incremental DOM updates */
let _pageHashes = [];

/**
 * Bumped on every initPreview() (project change). Chunked DOM updates capture
 * it at start and abort early if it changed while they were yielding, so stale
 * writes from a previous project never touch the new preview's contentDocument.
 */
let _frameGeneration = 0;

/** Whether the click-to-source handler has been set up on the iframe contentDocument */
let _clickHandlerSetup = false;

/**
 * Writes compiled HTML into the preview iframe via a Blob URL.
 *
 * The key insight: the flash-to-page-1 bug was caused by resetting
 * `frame.style.height = '100%'` before each navigation. That shrank the iframe
 * from its full content height (e.g. 12 000 px) to the container height (600 px),
 * which made the browser clamp `preview.scrollTop` to 0, the flash.
 *
 * Fix: on reloads, the iframe dimensions are left at their current px values
 * throughout the navigation. The parent container's scrollTop is never touched,
 * so the preview stays exactly where the user was reading.
 *
 * The Blob is built on the main thread: the HTML string is already in memory,
 * so Blob creation is cheap compared to the SVG rendering that precedes it.
 *
 * @param {HTMLIFrameElement} frame
 * @param {string} html
 * @returns {Promise<void>} resolves once the new content is rendered
 */
async function loadHtml(frame, html) {
    if (_currentBlobUrl) {
        URL.revokeObjectURL(_currentBlobUrl);
        _currentBlobUrl = null;
    }

    try {
        const blob = new Blob([html], { type: 'text/html;charset=utf-8' });
        _currentBlobUrl = URL.createObjectURL(blob);
    } catch (err) {
        // A real rejection (e.g. Blob/URL failure) must propagate so
        // `_doCompile` can surface the error instead of hanging the
        // scheduler, the previous `new Promise(async (resolve) => …)`
        // swallowed async rejections and left this pending forever.
        throw err;
    }

    // First load only: start at 100%/100% (no content to preserve)
    // On reloads, intentionally keep the existing px dimensions so the parent container's scrollTop is never clamped while the iframe is navigating to the new content
    if (!_frameInitialized) {
        frame.style.width  = '100%';
        frame.style.height = '100%';
    }

    return new Promise((resolve, reject) => {
        const onLoad = () => {
            frame.removeEventListener('load', onLoad);
            frame.removeEventListener('error', onError);
            _frameInitialized = true;
            requestAnimationFrame(() => {
                if (frame.contentDocument?.body) {
                    frame.contentDocument.body.style.zoom = previewZoom / 100;
                    const parent = frame.parentElement;
                    if (parent) frame.style.height = parent.clientHeight + 'px';
                    frame.style.overflow = 'hidden auto';
                    frame.style.width  = '';
                }
                // The previous code read `#zoom-input` here, but the
                // actual id in the DOM is `zoom-preview-input`
                // (see index.html). The lookup silently no-op'd; use the
                // correct id now so the zoom field reflects the rendered
                // zoom on first load.
                const zoomInput = document.getElementById('zoom-preview-input');
                if (zoomInput) zoomInput.value = previewZoom;
                resolve();
            });
        };
        const onError = () => {
            frame.removeEventListener('load', onLoad);
            frame.removeEventListener('error', onError);
            reject(new Error('iframe failed to load preview content'));
        };
        frame.addEventListener('load', onLoad);
        frame.addEventListener('error', onError);
        frame.src = _currentBlobUrl;
    });
}

/**
 * Scrolls `previewContainer` so that the rendered preview position `jumpPos`
 * (returned by the Rust `jump_from_cursor` call) is visible near the top third.
 *
 * @param {HTMLIFrameElement} frame
 * @param {HTMLElement} previewContainer  The scrollable .preview-content div
 * @param {{ page: number, x: number, y: number }} jumpPos  Typst coordinates (pt, 1-based page)
 */
export function scrollToJumpPos(frame, previewContainer, jumpPos) {
    if (!jumpPos || !frame.contentDocument) return;
    const { page, y } = jumpPos;
    const pages = frame.contentDocument.querySelectorAll('.page');
    if (!pages || page < 1 || page > pages.length) {
        console.debug(`[scroll] page ${page} out of range`);
        return;
    }
    const pageEl = pages[page - 1];
    const PX_PER_PT = 96 / 72;
    const scale = previewZoom / 100;
    const yPx = y * PX_PER_PT * scale;
    const docEl = frame.contentDocument.documentElement;
    // offsetTop est en coordonnées LAYOUT (non zoomées), mais scrollTop
    // est dans le système du viewport qui tient compte du zoom CSS sur <body>.
    // Formule vérifiée : rect.top = offsetTop × scale − scrollTop.
    const target = pageEl.offsetTop * scale + yPx - previewContainer.clientHeight * 0.3;
    console.debug(
        `[scroll] page=${page} y=${y.toFixed(1)}pt ` +
        `offsetTop=${pageEl.offsetTop} yPx=${yPx.toFixed(1)} ` +
        `clientH=${previewContainer.clientHeight} ` +
        `docEl.scrollTop=${docEl.scrollTop} target=${target.toFixed(0)}`
    );
    docEl.scrollTop = Math.max(0, target);

    // Vérification fiable : après paint, rect.top devrait être ~0 si le scroll est correct
    requestAnimationFrame(() => {
        const d = frame.contentDocument;
        const rect = pageEl.getBoundingClientRect();
        console.debug(
            `[scroll-verify] rect.top=${rect.top.toFixed(0)} ` +
            `body.scrollTop=${d.body.scrollTop} ` +
            `html.scrollTop=${d.documentElement.scrollTop} ` +
            `html.scrollHeight=${d.documentElement.scrollHeight} ` +
            `scrollH=${d.documentElement.scrollHeight} ` +
            `clientH=${d.documentElement.clientHeight}`
        );
    });
}

/**
 * Sets up a click handler on the iframe contentDocument that maps click
 * positions to one of:
 *  - embedded panel: `onRegion(page, x, y)` resolves the click and moves the
 *    editor cursor (invoke `resolve_preview_click`);
 *  - external window: `onRegion(page, x, y)` forwards the coordinates to the
 *    main window, which performs the resolution there.
 * @param {HTMLIFrameElement} frame
 * @param {(page: number, x: number, y: number) => void} onRegion
 */
export function setupPreviewClickHandler(frame, onRegion) {
    const doc = frame.contentDocument;
    if (!doc || typeof onRegion !== 'function') return;
    doc.addEventListener('click', (event) => {
        // Prevent the iframe from claiming focus away from the parent editor.
        event.preventDefault();

        const svg = event.target.closest('svg');
        if (!svg) return;
        const pageDiv = svg.closest('.page');
        if (!pageDiv) return;
        const pages = doc.querySelectorAll('.page');
        const pageIndex = Array.from(pages).indexOf(pageDiv);
        if (pageIndex < 0) return;

        const rect = svg.getBoundingClientRect();
        const viewBox = svg.getAttribute('viewBox');
        if (!viewBox) return;
        const parts = viewBox.trim().split(/\s+/).map(Number);
        if (parts.length !== 4) return;
        const [, , vbW, vbH] = parts;

        const x = ((event.clientX - rect.left) / rect.width) * vbW;
        const y = ((event.clientY - rect.top) / rect.height) * vbH;

        const page = pageIndex + 1;
        console.debug(`[click] page=${page} x=${x.toFixed(1)} y=${y.toFixed(1)}`);
        // Defer so the browser finishes processing the iframe click before the
        // IPC / event dispatch happens (may move focus back to the editor).
        setTimeout(() => onRegion(page, x, y), 0);
    });
}

/**
 * click-to-source for the embedded panel: resolves the click against the live
 * editor source and asks the caller to move the cursor to the result.
 */
async function handleRegionClick(page, x, y) {
    const source = _opts.getSource();
    try {
        const result = await invoke('resolve_preview_click', {
            source,
            page,
            x,
            y,
        });
        console.debug('[click] result:', result);
        if (result) {
            _opts.onClickRegion?.(result);
        }
    } catch (_) {
        console.warn('[click] resolve_preview_click threw', _);
    }
}

/**
 * Serializes `renderUpdate` calls.
 *
 * The external preview window receives `preview:update` events without awaiting
 * the previous render (`preview-window.js`), and the DOM update is chunked (it
 * yields to the event loop every ~8 ms). Two overlapping updates could then
 * interleave: a full first load racing a diff payload made the diff win the
 * iframe navigation, leaving the fresh window with only the changed pages; the
 * next diff payload then rebuilt the body from an empty page list and blanked
 * the preview. Queueing keeps the payload order and makes the last one win.
 */
let _renderQueue = Promise.resolve();

/**
 * Renders compiled pages into a preview frame. Shared by the embedded panel
 * and the external preview window.
 *
 * First load builds a full document and loads it via a Blob URL; subsequent
 * updates are applied incrementally (only pages whose hash changed), preserving
 * scroll position. Updates are serialized per window (see `_renderQueue`).
 *
 * @param {HTMLIFrameElement} frame
 * @param {HTMLElement} preview  scrolling container
 * @param {Array<{svg: string, hash: string}>} pages
 * @param {object} [opts]
 * @param {({page:number,x:number,y:number}|null)} [opts.jumpPos]
 * @param {boolean} [opts.autoFit=true]
 * @param {function} [opts.onZoomChange]
 * @param {function} [opts.onClickRegion] (page, x, y) => void
 * @returns {Promise<void>} resolves once this payload was rendered
 */
export function renderUpdate(frame, preview, pageHashes, changedPages, opts = {}) {
    // Capture the error state at request time: a queued payload must not hide
    // an error reported after it was queued.
    const errorVersion = _errorVersion;
    const run = _renderQueue.then(() =>
        _renderUpdate(frame, preview, pageHashes, changedPages, opts, errorVersion));
    // A failed render must not block the following ones forever.
    _renderQueue = run.then(() => undefined, () => undefined);
    return run;
}

async function _renderUpdate(frame, preview, pageHashes, changedPages, opts, errorVersion) {
    const { jumpPos = null, autoFit = true, onZoomChange, onClickRegion } = opts;
    // Do not hide an error that was reported after this payload was queued:
    // only a render that saw the error-free state may clear it.
    if (errorVersion === _errorVersion) clearPreviewError(preview, frame);

    if (_frameInitialized && frame.contentDocument?.body) {
        // ## Incremental update ##########################################
        // Only touch page divs whose hash has changed.
        // No iframe navigation → no full SVG re-parse → much faster for
        // large documents where only a few pages actually changed.
        // Chunked: yields between pages so keystrokes are processed during
        // the write instead of freezing the UI for the whole update.
        await _applyIncrementalUpdate(frame, pageHashes, changedPages);
        // Resize the iframe shell to fit potentially new content height.
        // Must happen before scrollToJumpPos so the parent container's
        // scroll range reflects the new content height; otherwise the
        // scrollTop is clamped to the stale range and the preview appears
        // to jump to the end of the document.
        requestAnimationFrame(() => {
            const doc = frame.contentDocument;
            const beforeHeight = frame.style.height;
            const scrollH = doc.documentElement.scrollHeight;
            const beforeScroll = preview.scrollTop;
            const beforeClientH = preview.clientHeight;
            // Make iframe fit container height so it scrolls internally
            frame.style.height = beforeClientH + 'px';
            frame.style.overflow = 'hidden auto';
            if (jumpPos) scrollToJumpPos(frame, preview, jumpPos);
            console.debug(
                `[rAF] beforeHeight=${beforeHeight} frameH=${frame.clientHeight} ` +
                `scrollH=${scrollH} docEl.scrollTop=${doc.documentElement.scrollTop}`
            );
        });
    } else {
        // ## First load ##################################################
        // Assemble full HTML from page array and load via Blob URL.
        const html = _buildPreviewHtml(changedPages);
        _pageHashes = pageHashes;
        await loadHtml(frame, html);
        if (jumpPos) scrollToJumpPos(frame, preview, jumpPos);
        if (autoFit) {
            fitPreviewToWidth(preview, frame);
            onZoomChange?.();
        }
    }
    if (!_clickHandlerSetup && onClickRegion && frame.contentDocument) {
        setupPreviewClickHandler(frame, onClickRegion);
        _clickHandlerSetup = true;
    }
}

async function _doCompile(source, preview, frame, onDiagnostics, getCursor, onZoomChange, onSuccess, onError) {
    const cursor = getCursor?.() ?? null;
    // Capture the request kind once: `_needsFullRender` may change while the
    // compile is in flight (e.g. the external preview window becomes ready).
    const full = _needsFullRender;
    const fullRenderVersion = _fullRenderVersion;
    const t0 = performance.now();
    try {
        const result = await invoke('render_preview', {
            source,
            cursor,
            full,
        });
        const ipcMs = Math.round(performance.now() - t0);
        const { pages: changedPages, page_hashes: pageHashes, jump_pos: jumpPos, timings } = result;
        _lastJumpPos = jumpPos ?? null;
        console.debug('[compile] jumpPos:', jumpPos);

        let writeMs = 0;
        if (isExternalPreviewActive()) {
            // Preview window is open: forward the compiled pages there, it owns
            // the DOM writing, the auto-fit and the error overlay.
            window.__TAURI__.event.emit('preview:update', {
                pages: changedPages,
                pageHashes,
                jumpPos: _lastJumpPos,
            });
        } else {
            const tWrite = performance.now();
            await renderUpdate(frame, preview, pageHashes, changedPages, {
                jumpPos: _lastJumpPos,
                autoFit: true,
                onZoomChange,
                onClickRegion: handleRegionClick,
            });
            writeMs = Math.round(performance.now() - tWrite);
        }
        // The full payload reached its target: later compiles may go back to
        // diffing. Do not clear the flag if another full request arrived while
        // this compile was in flight: the coalesced pending run must still send
        // every page.
        if (full && _fullRenderVersion === fullRenderVersion) {
            _needsFullRender = false;
        }
        onDiagnostics?.([]);
        onSuccess?.();
        // Profiling is gated behind a localStorage flag (default off) so
        // successful compiles stay silent in the console. Set
        // `preview-debug=true` in localStorage to enable.
        if (timings && typeof localStorage !== 'undefined' && localStorage.getItem('preview-debug') === 'true') {
            console.log(
                `[Profiling] monde: ${timings.world_ms}ms | compil: ${timings.compile_ms}ms` +
                ` | SVG: ${timings.svg_ms}ms | total Rust: ${timings.total_ms}ms` +
                ` | IPC: ${ipcMs}ms | écriture: ${writeMs}ms`
            );
        }
    } catch (error) {
        const diagnostics = Array.isArray(error) ? error : [];
        onDiagnostics?.(diagnostics);
        const msg = diagnostics.length > 0
            ? diagnostics.map(d => {
                const loc = d.line != null ? ` (ligne ${d.line}, col ${d.column})` : '';
                return `${d.message}${loc}`;
              }).join('\n')
            : String(error);
        if (isExternalPreviewActive()) {
            window.__TAURI__.event.emit('preview:update', { hasError: true, message: msg });
        } else {
            showPreviewError(preview, frame, msg);
        }
        onError?.(diagnostics, msg);
    }
}

export function zoomPreviewIn(frameEl, previewEl)    { setPreviewZoom(previewZoom + 10, frameEl, previewEl); }
export function zoomPreviewOut(frameEl, previewEl)   { setPreviewZoom(previewZoom - 10, frameEl, previewEl); }
export function zoomPreviewReset(frameEl, previewEl) { setPreviewZoom(100, frameEl, previewEl); }
export function getPreviewZoom() { return previewZoom; }

/**
 * Fits the preview zoom so the page fills the available pane width.
 * Safe to call any time after the first render.
 */
export function fitPreviewToWidth(previewEl, frameEl) {
    const preview = previewEl ?? document.getElementById('preview');
    const frame   = frameEl   ?? document.getElementById('preview-frame');
    if (!frame || !preview || !_frameInitialized) return;

    // Measure the first page's rendered width inside the iframe.
    // This is the actual content width at the current zoom level.
    const firstPage = frame.contentDocument?.querySelector?.('.page');
    if (!firstPage) return;
    const pageWidth = firstPage.getBoundingClientRect().width;
    if (pageWidth === 0) return;

    // Divide by current zoom to get the natural (unzoomed) page width.
    const naturalWidth = pageWidth / (previewZoom / 100);
    // Leave a small margin so the page doesn't clip against the scrollbar
    const available = preview.clientWidth - 16;
    if (available <= 0) return;

    setPreviewZoom(Math.floor((available / naturalWidth) * 100), frame, preview);
}

export function setPreviewZoom(value, frameEl, previewEl) {
    previewZoom = Math.min(400, Math.max(20, value));
    const frame   = frameEl   ?? document.getElementById('preview-frame');
    const preview = previewEl ?? document.getElementById('preview');
    if (!frame || !preview || !frame.contentDocument?.body) return;
    frame.contentDocument.body.style.zoom = previewZoom / 100;
    frame.style.height = preview.clientHeight + 'px';
    frame.style.overflow = 'hidden auto';
    if (_lastJumpPos) scrollToJumpPos(frame, preview, _lastJumpPos);
}
