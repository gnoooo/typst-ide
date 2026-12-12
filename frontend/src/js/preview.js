/**
 * Preview
 *  Compiles Typst source and renders it into a preview iframe.
 *
 * The module has two roles:
 *  - main window: `initPreview(opts)` wires the editor to the compile pipeline
 *    and renders into the embedded pane, or when the external preview window
 *    is active (`isExternalPreviewActive()`), forwards the compiled layout to
 *    it via the `preview:update` event instead of writing the local DOM;
 *  - preview window: the exported render primitives (`renderUpdate`,
 *    `showPreviewError`, `setupPreviewClickHandler`, zoom helpers) are reused
 *    to draw the layout received from the main window (`preview-window.js`).
 *
 * ## Lazy (virtualized) pages
 * A compile only returns the layout of the document: the hash and the size of
 * every page (`render_preview`). The preview lays out one placeholder per page
 * at its real size (so scrolling, the scrollbar and jump-to-cursor behave as if
 * every page was there) and fetches the SVG of the pages it actually shows
 * whose hash changed (`preview_pages`). On a large document, typing therefore
 * only renders, transfers and parses the visible pages instead of every page
 * that changed. Each window fetches its own pages, so the external preview
 * window never receives SVG through the main window (a double IPC hop).
 *
 * ## API
 * initPreview(opts)
 *  * opts.getSources() -> { source, mainPath, active }: the main file content and
 *    path, and the other file shown in the editor (see workspace.js); or
 *    opts.getSource() -> string for a single file
 *  * opts.getCursorPath() -> string|null: project-relative file of the cursor
 *  * opts.formatDiagnostic(d) -> string: one-line text of a diagnostic
 *  * opts.onChange(cb) -> void: registers `cb` to be called whenever the source changes
 *  * opts.preview: HTMLElement container for the preview (used to show error messages)
 *  * opts.frame: HTMLIFrameElement where the compiled HTML should be written
 *  * opts.debounceMs: number of milliseconds to wait after a change before recompiling (default: adaptive)
 *
 * renderUpdate(frame, preview, { pageHashes, pageSizes }, { jumpPos, autoFit, onZoomChange, onClickRegion, onVisiblePages }) -> Promise<void>
 *  * Lays out the pages in `frame` and fetches the visible ones that changed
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

// ### Preview document (loaded into the iframe once) ###########################

const PREVIEW_CSS = `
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
  flex: none;
  background: white;
  overflow: hidden;
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.12);
}
.page svg { display: block; cursor: pointer; }
`;

/** Empty preview document: pages are laid out and filled afterwards. */
function _buildPreviewHtml() {
    return `<!DOCTYPE html>\n<html lang="en">\n<head>\n  <meta charset="UTF-8">\n  <style>${PREVIEW_CSS}</style>\n</head>\n<body></body>\n</html>`;
}

/** Max time spent writing SVG innerHTML before yielding to the event loop (ms). */
const DOM_WRITE_BUDGET_MS = 8;

/**
 * Margin around the viewport, as a fraction of its height, in which pages are
 * fetched ahead of time (scrolling one screen up or down shows rendered pages).
 */
const PREFETCH_MARGIN = '100%';

/**
 * Pages whose SVG stays in the DOM while scrolled far away. Above this, the
 * pages leaving the prefetch area are emptied again (their SVG stays cached
 * Rust side, coming back is a cache hit): a long document scrolled end to end
 * no longer keeps every page's SVG alive in the webview.
 */
const MAX_LIVE_PAGES = 40;

/** Resolves on the next macrotask. Lets the event loop process input (Monaco
 * keystrokes share this thread) between chunks of preview DOM work. */
function _yieldToEventLoop() {
    return new Promise((resolve) => setTimeout(resolve, 0));
}

// ### Page layout ##############################################################

/** Layout of the last compile rendered in this window. */
let _layout = { pageHashes: [], pageSizes: [] };

/** Hash of the SVG currently shown by each page div (`null` = placeholder). */
let _shown = [];

/** Indices of the pages inside the viewport (+ prefetch margin). */
const _visible = new Set();

/** IntersectionObserver tracking `_visible`, bound to the current iframe document. */
let _observer = null;

/** Frame the observer and the page fetches work on. */
let _observedFrame = null;

/** Called with the sorted visible page indices whenever they change. */
let _onVisiblePages = null;

/** A `preview_pages` fetch is in flight / another one was requested meanwhile. */
let _fetchRunning = false;
let _fetchDirty = false;

/** Returns the page divs of the iframe document, in order. */
function _pageDivs(doc) {
    return Array.from(doc.querySelectorAll('.page'));
}

/** Sorted indices of the pages currently visible (with the prefetch margin). */
export function getVisiblePages() {
    return [..._visible].sort((a, b) => a - b);
}

function _notifyVisible() {
    _onVisiblePages?.(getVisiblePages());
}

/**
 * Creates the IntersectionObserver of the iframe document. Without
 * IntersectionObserver (tests), every page counts as visible.
 */
function _setupObserver(frame) {
    _observer?.disconnect();
    _observer = null;
    _visible.clear();
    _observedFrame = frame;
    const doc = frame.contentDocument;
    const IO = frame.contentWindow?.IntersectionObserver;
    if (!doc || typeof IO !== 'function') return;
    try {
        _observer = new IO((entries) => {
            for (const entry of entries) {
                const index = Number(entry.target.dataset.index);
                if (entry.isIntersecting) {
                    _visible.add(index);
                } else {
                    _visible.delete(index);
                    _releaseIfTooMany(entry.target, index);
                }
            }
            _notifyVisible();
            _refreshVisiblePages(frame);
        }, { root: doc, rootMargin: `${PREFETCH_MARGIN} 0px` });
    } catch {
        // Older engines reject a Document root: fall back to the viewport.
        _observer = new IO((entries) => {
            for (const entry of entries) {
                const index = Number(entry.target.dataset.index);
                if (entry.isIntersecting) _visible.add(index);
                else _visible.delete(index);
            }
            _notifyVisible();
            _refreshVisiblePages(frame);
        });
    }
}

/** Empties a page that left the prefetch area when too many pages are live. */
function _releaseIfTooMany(div, index) {
    let live = 0;
    for (const hash of _shown) if (hash) live++;
    if (live <= MAX_LIVE_PAGES || !_shown[index]) return;
    div.replaceChildren();
    _shown[index] = null;
}

/**
 * Adjusts the page divs to `layout`: trailing divs are added or removed, every
 * div gets the size of its page. The content of a page whose hash changed is
 * kept until its new SVG arrives (no blank flash), then replaced.
 */
function _applyLayout(frame, layout) {
    const doc = frame.contentDocument;
    if (!doc?.body) return;
    const { pageHashes, pageSizes } = layout;
    const divs = _pageDivs(doc);

    for (let i = divs.length - 1; i >= pageHashes.length; i--) {
        _observer?.unobserve(divs[i]);
        divs[i].remove();
        _visible.delete(i);
    }
    divs.length = Math.min(divs.length, pageHashes.length);
    _shown.length = Math.min(_shown.length, pageHashes.length);

    for (let i = divs.length; i < pageHashes.length; i++) {
        const div = doc.createElement('div');
        div.className = 'page';
        div.dataset.index = String(i);
        doc.body.appendChild(div);
        divs.push(div);
        _shown[i] = null;
        if (_observer) _observer.observe(div);
        else _visible.add(i);
    }

    for (let i = 0; i < divs.length; i++) {
        const [w, h] = pageSizes[i] ?? [595.28, 841.89];
        const width = `${w}pt`;
        const height = `${h}pt`;
        if (divs[i].style.width !== width) divs[i].style.width = width;
        if (divs[i].style.height !== height) divs[i].style.height = height;
    }

    _layout = { pageHashes: pageHashes.slice(), pageSizes: pageSizes.slice() };
}

/**
 * Fetches the SVG of the visible pages whose shown content is outdated.
 * Serialized: a request made while a fetch is in flight re-runs it once done.
 */
async function _refreshVisiblePages(frame) {
    if (_fetchRunning) {
        _fetchDirty = true;
        return;
    }
    _fetchRunning = true;
    try {
        do {
            _fetchDirty = false;
            await _fetchOnce(frame);
        } while (_fetchDirty);
    } finally {
        _fetchRunning = false;
    }
}

async function _fetchOnce(frame) {
    const generation = _frameGeneration;
    const { pageHashes } = _layout;
    const pages = getVisiblePages()
        .filter((i) => i < pageHashes.length && _shown[i] !== pageHashes[i])
        .map((index) => ({ index, hash: pageHashes[index] }));
    if (pages.length === 0) return;

    let rendered;
    try {
        rendered = await invoke('preview_pages', { pages });
    } catch (error) {
        console.warn('[preview] preview_pages failed', error);
        return;
    }
    if (generation !== _frameGeneration || !Array.isArray(rendered)) return;

    const doc = frame.contentDocument;
    if (!doc?.body) return;
    const divs = _pageDivs(doc);
    let lastYield = performance.now();
    for (const { index, hash, svg } of rendered) {
        if (generation !== _frameGeneration) return;
        // A newer layout may have arrived while yielding: only write pages
        // that still match it (the next fetch picks the others up).
        if (_layout.pageHashes[index] !== hash || !divs[index]) continue;
        divs[index].innerHTML = svg;
        _shown[index] = hash;
        const now = performance.now();
        if (now - lastYield > DOM_WRITE_BUDGET_MS) {
            await _yieldToEventLoop();
            lastYield = performance.now();
        }
    }
}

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
 * Longest time edits may keep postponing a compile, as a multiple of the
 * debounce (bounded below). A plain debounce restarts on every keystroke, so
 * while typing continuously nothing compiled and the preview neither updated
 * nor followed the cursor until the user paused.
 */
const MAX_WAIT_FACTOR = 3;
const MAX_WAIT_MIN = 400;

/** Longest time continuous edits may postpone a compile, for a given debounce. */
export function maxCompileWait(debounce) {
    return Math.max(MAX_WAIT_MIN, debounce * MAX_WAIT_FACTOR);
}

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

/**
 * Returns the debounce delay before a compile.
 *
 * Once a compile has run, the delay follows its measured cost (compile + IPC
 * + DOM update, see `_lastCompileMs`): there is no point in compiling more
 * often than a compile takes, and a fast machine should not wait as long as a
 * slow one. A 300-page document compiling in ~230 ms waits ~230 ms instead of
 * the 500 ms its size alone would give. Before the first compile, it scales
 * with document size: small docs (< 5k chars) 100 ms, large docs (50k+) 500 ms.
 *
 * @param {number} charCount
 * @param {number|null} [compileMs] Cost of the last compile, if known
 */
export function adaptiveDebounce(charCount, compileMs = null) {
    if (compileMs != null) return clamp(Math.round(compileMs), DEBOUNCE_MIN, DEBOUNCE_MAX);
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
 * Small docs keep the short gap so the preview stays snappy. Once a compile
 * has run, the gap is half its measured cost (same bounds).
 *
 * @param {number} charCount
 * @param {number|null} [compileMs] Cost of the last compile, if known
 */
export function adaptiveThrottleGap(charCount, compileMs = null) {
    if (compileMs != null) return clamp(Math.round(compileMs / 2), THROTTLE_GAP_MIN, THROTTLE_GAP_MAX);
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
 * @param {() => object}      [opts.getSources]   Compile sources, see `_sources`
 * @param {() => string}      [opts.getSource]    Main file content (single-file callers)
 * @param {() => string|null} [opts.getCursorPath] Project-relative file of the cursor
 * @param {(d) => string}     [opts.formatDiagnostic] One-line text of a diagnostic
 * @param {(cb) => void}      opts.onChange       Called on every editor change
 * @param {HTMLElement}       opts.preview
 * @param {HTMLIFrameElement} opts.frame
 * @param {number}            [opts.debounceMs]   Base debounce (default: adaptive)
 * @param {function}          [opts.onDiagnostics] Monaco marker callback
 * @param {function}          [opts.getCursor]    Returns Monaco cursor position
 * @param {function}          [opts.onCursorChange] Registers a callback on cursor moves
 * @param {boolean}           [opts.autoFit=true] Fit zoom on first render
 * @param {function}          [opts.onZoomChange] Called after zoom changes
 * @param {function}          [opts.getSourceLength] Returns char count without full serialization
 * @param {function}          [opts.onSuccess]    Called after a successful compile
 * @param {function}          [opts.onError]      Called with (diagnostics, message) on error
 *                                                (errors first, then warnings)
 * @param {function}          [opts.onClickRegion] Called with ({ line, column }) when user clicks a text region
 */
export function initPreview(opts) {
    _opts = opts;
    _frameInitialized = false;
    _clickHandlerSetup = false;
    _layout = { pageHashes: [], pageSizes: [] };
    _shown = [];
    _frameGeneration++;
    // Reset the scheduler flags too: if a previous `_runCompile` ever
    // got stuck (e.g. `loadHtml` hung), `_compileRunning` would stay `true`
    // forever and block all future compiles. Since `initPreview` is the only
    // place that re-arms the scheduler, doing it here fully resets the state.
    _compileRunning = false;
    _pendingRun = false;
    clearTimeout(_debounceTimer);
    _debounceTimer = undefined;
    _firstPendingEdit = null;
    _editedSinceCompile = false;
    clearTimeout(_cursorTimer);
    _lastCompileEnd = 0;
    _lastCompileMs = null;
    const { onChange, debounceMs } = opts;

    onChange(() => {
        _editedSinceCompile = true;
        const autoCompile = document.getElementById('auto-compile');
        if (autoCompile && !autoCompile.checked) return;
        clearTimeout(_debounceTimer);
        // Use explicit debounceMs if provided, otherwise adapt to document size
        // getSourceLength() avoids a full getValue() serialization for the length
        const delay = debounceMs ?? adaptiveDebounce(
            opts.getSourceLength ? opts.getSourceLength() : (_lastSourceLength ?? 0),
            _lastCompileMs
        );
        // Debounce, but never postpone a compile by more than the max wait
        // since the first edit not compiled yet: while typing continuously the
        // preview keeps updating and following the cursor.
        const now = performance.now();
        if (_firstPendingEdit === null) _firstPendingEdit = now;
        const deadline = _firstPendingEdit + maxCompileWait(delay);
        _debounceTimer = setTimeout(() => {
            _firstPendingEdit = null;
            scheduleCompile();
        }, Math.max(0, Math.min(delay, deadline - now)));
    });

    // Pages shown by the external preview window: prerendered by the next
    // compile like the embedded preview's own visible pages.
    // Cursor moves that are not edits (arrows, clicks, search): follow them
    // from the last compiled document, without compiling.
    opts.onCursorChange?.(() => {
        clearTimeout(_cursorTimer);
        _cursorTimer = setTimeout(_followCursor, CURSOR_FOLLOW_DELAY);
    });

    window.__TAURI__.event?.listen?.('preview:visible', (event) => {
        const pages = event?.payload?.pages;
        if (Array.isArray(pages)) _externalVisible = pages;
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
 */
export function forceCompile() {
    scheduleCompile();
}

// ### Module state #############################################################

/** Stored options from initPreview */
let _opts = null;

/** Whether a compile is currently in flight */
let _compileRunning = false;

/** Visible pages last reported by the external preview window. */
let _externalVisible = [];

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
 * After that, all subsequent updates go through direct DOM updates\
 * (no frame.src change = no navigation = no scroll reset)\
 * Reset to false when initPreview() is called (project change)\
 */
let _frameInitialized = false;

/** @type {ReturnType<typeof setTimeout>|undefined} */
let _debounceTimer;

/** Time of the first edit not compiled yet (null when none is pending). */
let _firstPendingEdit = null;

/**
 * Whether the editor content changed since the last compile read it. While
 * true, the last compiled document does not match the editor: cursor moves are
 * not followed from it (the coming compile jumps to the cursor anyway).
 */
let _editedSinceCompile = false;

/** Delay before following a cursor move (coalesces key repeats). */
const CURSOR_FOLLOW_DELAY = 80;

/** @type {ReturnType<typeof setTimeout>|undefined} */
let _cursorTimer;

/**
 * Scrolls the preview to the editor cursor using the last compiled document
 * (`preview_jump`, no compile). Skipped while an edit is not compiled yet.
 */
async function _followCursor() {
    if (!_opts || _editedSinceCompile) return;
    const external = isExternalPreviewActive();
    if (!external && !_frameInitialized) return;
    const cursor = _opts.getCursor?.();
    if (!cursor) return;
    let jumpPos;
    try {
        jumpPos = await invoke('preview_jump', { cursor, path: _opts.getCursorPath?.() ?? null });
    } catch (error) {
        console.warn('[preview] preview_jump failed', error);
        return;
    }
    // An edit made meanwhile gets its own jump from the next compile.
    if (!jumpPos || _editedSinceCompile) return;
    _lastJumpPos = jumpPos;
    if (isExternalPreviewActive()) {
        window.__TAURI__.event.emit('preview:jump', { jumpPos });
    } else {
        scrollToJumpPos(_opts.frame, _opts.preview, jumpPos);
    }
}

/** Timestamp of the last compile completion (for throttle gap) */
let _lastCompileEnd = 0;

/** Wall-clock cost of the last compile in ms (null before the first one) */
let _lastCompileMs = null;

// ### Compile scheduler ########################################################

/**
 * Arguments of a compile: `opts.getSources()`, or the single-file
 * `opts.getSource()` (main file at its default path).
 * @returns {{ source: string, mainPath?: string|null, active?: {path: string, content: string}|null }}
 */
function _sources() {
    return _opts.getSources ? _opts.getSources() : { source: _opts.getSource() };
}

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
    const gap = adaptiveThrottleGap(_lastSourceLength ?? 0, _lastCompileMs);
    const sinceLast = performance.now() - _lastCompileEnd;
    if (_lastCompileEnd > 0 && sinceLast < gap) {
        setTimeout(_runCompile, gap - sinceLast);
        return;
    }

    _compileRunning = true;
    _pendingRun = false;
    const { preview, frame, onDiagnostics, getCursor, onZoomChange, onSuccess, onError } = _opts;

    // No yield needed: the debounce (100-500ms) already ensures Monaco has processed all keystrokes before we reach here.
    // Adding a requestAnimationFrame+setTimeout here was firing between GTK IME key events (e.g. between Shift keydown and a letter keydown),
    // corrupting WebKitGTK's input method state and causing the first Shift+Letter after a selection to be silently dropped
    const sources = _sources();
    _editedSinceCompile = false;
    _lastSourceLength = sources.source.length + (sources.active?.content.length ?? 0);
    const start = performance.now();
    try {
        await _doCompile(sources, preview, frame, onDiagnostics, getCursor, onZoomChange, onSuccess, onError);
    } finally {
        _compileRunning = false;
        _lastCompileEnd = performance.now();
        _lastCompileMs = _lastCompileEnd - start;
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

let previewZoom = 100;
let _lastJumpPos = null;
/** Active blob URL for the initial iframe load, revoked on first replace */
let _currentBlobUrl = null;

/**
 * Bumped on every initPreview() (project change). Chunked DOM updates capture
 * it at start and abort early if it changed while they were yielding, so stale
 * writes from a previous project never touch the new preview's contentDocument.
 */
let _frameGeneration = 0;

/** Whether the click-to-source handler has been set up on the iframe contentDocument */
let _clickHandlerSetup = false;

/**
 * Loads the (empty) preview document into the iframe via a Blob URL.
 *
 * Done once per preview: afterwards pages are laid out and filled through
 * direct DOM updates, so the iframe never navigates again and the scroll
 * position is kept.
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

    const blob = new Blob([html], { type: 'text/html;charset=utf-8' });
    _currentBlobUrl = URL.createObjectURL(blob);

    // First load only: start at 100%/100% (no content to preserve)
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
 * Part of the viewport, as fractions of its height, in which the cursor
 * position counts as comfortably visible: a compile does not scroll while it
 * stays inside (typing a paragraph does not nudge the preview at each wrap).
 * Kept around the middle: with a band reaching 80 %, text written downwards
 * drifted to the bottom edge before the preview moved, so the preview mostly
 * showed what was above the edit.
 */
const JUMP_COMFORT_TOP = 0.3;
const JUMP_COMFORT_BOTTOM = 0.7;
/**
 * Where a jump puts the cursor position, as a fraction of the viewport height.
 * Slightly above the middle: text is mostly written downwards, so the
 * position then moves between 40 % and 70 %, around the middle.
 */
const JUMP_ANCHOR = 0.4;

/**
 * Scrolls the preview so that the rendered position `jumpPos` (computed from
 * the editor cursor by `render_preview`) is around the middle of the viewport.
 *
 * Unless `force` is set, nothing moves while the position is already inside
 * the comfortable part of the viewport.
 *
 * @param {HTMLIFrameElement} frame
 * @param {HTMLElement} previewContainer  The .preview-content div holding the iframe
 * @param {{ page: number, x: number, y: number }} jumpPos  Typst coordinates (pt, 1-based page)
 * @param {{ force?: boolean }} [opts]
 * @returns {boolean} whether the preview was scrolled
 */
export function scrollToJumpPos(frame, previewContainer, jumpPos, { force = false } = {}) {
    if (!jumpPos || !frame.contentDocument) return false;
    const { page, y } = jumpPos;
    const pages = frame.contentDocument.querySelectorAll('.page');
    if (!pages || page < 1 || page > pages.length) return false;
    const pageEl = pages[page - 1];
    const docEl = frame.contentDocument.documentElement;
    const viewport = docEl.clientHeight || previewContainer.clientHeight;
    // Measured, not computed from offsetTop × zoom: under the native webview
    // zoom (set_webview_zoom), WebKitGTK returns offsetTop multiplied by that
    // zoom while scrollTop and getBoundingClientRect are not, which put the
    // jump target off by the zoom factor (a page above at 90 %, on page 5).
    // The client rect and scrollTop share the same units at every zoom.
    const rect = pageEl.getBoundingClientRect();
    const pageHeightPt = parseFloat(pageEl.style.height) || 841.89;
    const positionY = docEl.scrollTop + rect.top + (y / pageHeightPt) * rect.height;
    const inView = positionY - docEl.scrollTop;
    if (!force && inView >= viewport * JUMP_COMFORT_TOP && inView <= viewport * JUMP_COMFORT_BOTTOM) {
        return false;
    }
    docEl.scrollTop = Math.max(0, positionY - viewport * JUMP_ANCHOR);
    return true;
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
        const pageIndex = Number(pageDiv.dataset.index);
        if (!Number.isInteger(pageIndex) || pageIndex < 0) return;

        const rect = svg.getBoundingClientRect();
        const viewBox = svg.getAttribute('viewBox');
        if (!viewBox) return;
        const parts = viewBox.trim().split(/\s+/).map(Number);
        if (parts.length !== 4) return;
        const [, , vbW, vbH] = parts;

        const x = ((event.clientX - rect.left) / rect.width) * vbW;
        const y = ((event.clientY - rect.top) / rect.height) * vbH;

        const page = pageIndex + 1;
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
    const sources = _sources();
    try {
        const result = await invoke('resolve_preview_click', {
            ...sources,
            page,
            x,
            y,
        });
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
 * the previous render (`preview-window.js`), and the first load navigates the
 * iframe. Two overlapping updates could otherwise interleave (two navigations,
 * or a layout applied to a document being replaced). Queueing keeps the payload
 * order and makes the last one win.
 */
let _renderQueue = Promise.resolve();

/**
 * Renders a compiled layout into a preview frame. Shared by the embedded panel
 * and the external preview window.
 *
 * First load navigates the iframe to an empty preview document; every update
 * then lays out the pages (sized placeholders) and fetches the SVG of the
 * visible pages that changed, preserving the scroll position. Updates are
 * serialized per window (see `_renderQueue`).
 *
 * @param {HTMLIFrameElement} frame
 * @param {HTMLElement} preview  scrolling container
 * @param {{ pageHashes: string[], pageSizes: number[][] }} layout
 * @param {object} [opts]
 * @param {({page:number,x:number,y:number}|null)} [opts.jumpPos]
 * @param {boolean} [opts.autoFit=true]
 * @param {function} [opts.onZoomChange]
 * @param {function} [opts.onClickRegion] (page, x, y) => void
 * @param {function} [opts.onVisiblePages] (indices) => void, called when the visible pages change
 * @returns {Promise<void>} resolves once the layout is applied (pages keep loading after)
 */
export function renderUpdate(frame, preview, layout, opts = {}) {
    // Capture the error state at request time: a queued payload must not hide
    // an error reported after it was queued.
    const errorVersion = _errorVersion;
    const run = _renderQueue.then(() =>
        _renderUpdate(frame, preview, layout, opts, errorVersion));
    // A failed render must not block the following ones forever.
    _renderQueue = run.then(() => undefined, () => undefined);
    return run;
}

async function _renderUpdate(frame, preview, layout, opts, errorVersion) {
    const { jumpPos = null, autoFit = true, onZoomChange, onClickRegion, onVisiblePages } = opts;
    if (onVisiblePages) _onVisiblePages = onVisiblePages;
    // Do not hide an error that was reported after this payload was queued:
    // only a render that saw the error-free state may clear it.
    if (errorVersion === _errorVersion) clearPreviewError(preview, frame);

    const firstLoad = !(_frameInitialized && frame.contentDocument?.body);
    if (firstLoad) {
        _shown = [];
        await loadHtml(frame, _buildPreviewHtml());
        _setupObserver(frame);
    } else if (_observedFrame !== frame) {
        _setupObserver(frame);
    }

    _applyLayout(frame, layout);

    if (firstLoad) {
        if (autoFit) {
            fitPreviewToWidth(preview, frame);
            onZoomChange?.();
        }
        if (jumpPos) scrollToJumpPos(frame, preview, jumpPos, { force: true });
    } else {
        // Keep the iframe shell at the container height (it scrolls inside)
        // before scrolling, so the scroll range reflects the new layout.
        requestAnimationFrame(() => {
            frame.style.height = preview.clientHeight + 'px';
            frame.style.overflow = 'hidden auto';
            if (jumpPos) scrollToJumpPos(frame, preview, jumpPos);
        });
    }
    if (!_clickHandlerSetup && onClickRegion && frame.contentDocument) {
        setupPreviewClickHandler(frame, onClickRegion);
        _clickHandlerSetup = true;
    }

    // Pages already visible whose hash changed; the observer fetches the ones
    // that become visible after the jump scroll.
    _refreshVisiblePages(frame);
}

async function _doCompile(sources, preview, frame, onDiagnostics, getCursor, onZoomChange, onSuccess, onError) {
    const cursor = getCursor?.() ?? null;
    const external = isExternalPreviewActive();
    const t0 = performance.now();
    try {
        const result = await invoke('render_preview', {
            ...sources,
            cursor,
            prerender: external ? _externalVisible : getVisiblePages(),
        });
        const ipcMs = Math.round(performance.now() - t0);
        const { page_hashes: pageHashes, page_sizes: pageSizes, jump_pos: jumpPos, timings } = result;
        const layout = { pageHashes, pageSizes };
        _lastJumpPos = jumpPos ?? null;

        let writeMs = 0;
        if (isExternalPreviewActive()) {
            // Preview window is open: forward the layout there, it fetches its
            // own pages and owns the DOM, the auto-fit and the error overlay.
            window.__TAURI__.event.emit('preview:update', {
                pageHashes,
                pageSizes,
                jumpPos: _lastJumpPos,
            });
        } else {
            const tWrite = performance.now();
            await renderUpdate(frame, preview, layout, {
                jumpPos: _lastJumpPos,
                autoFit: true,
                onZoomChange,
                onClickRegion: handleRegionClick,
            });
            writeMs = Math.round(performance.now() - tWrite);
        }
        const warnings = Array.isArray(result.warnings) ? result.warnings : [];
        onDiagnostics?.(warnings);
        onSuccess?.(warnings);
        // Profiling is gated behind a localStorage flag (default off) so
        // successful compiles stay silent in the console. Set
        // `preview-debug=true` in localStorage to enable.
        if (timings && typeof localStorage !== 'undefined' && localStorage.getItem('preview-debug') === 'true') {
            console.log(
                `[Profiling] monde: ${timings.world_ms}ms | compil: ${timings.compile_ms}ms` +
                ` | SVG: ${timings.svg_ms}ms | total Rust: ${timings.total_ms}ms` +
                ` | IPC: ${ipcMs}ms | mise en page: ${writeMs}ms | pages: ${pageHashes.length}`
            );
        }
    } catch (error) {
        const diagnostics = Array.isArray(error) ? error : [];
        onDiagnostics?.(diagnostics);
        // The editor marks the warnings too, the message names the errors.
        const errors = diagnostics.filter(d => d.severity !== 'warning');
        const shown = errors.length > 0 ? errors : diagnostics;
        const msg = shown.length > 0
            ? shown.map(_opts?.formatDiagnostic ?? formatDiagnostic).join('\n')
            : String(error);
        if (isExternalPreviewActive()) {
            window.__TAURI__.event.emit('preview:update', { hasError: true, message: msg });
        } else {
            showPreviewError(preview, frame, msg);
        }
        onError?.(diagnostics, msg);
    }
}

/**
 * Default one-line text of a diagnostic (`opts.formatDiagnostic` replaces it).
 * @param {{message: string, line?: number|null, column?: number|null}} d
 */
function formatDiagnostic(d) {
    const loc = d.line != null ? ` (ligne ${d.line}, col ${d.column})` : '';
    return `${d.message}${loc}`;
}

export function zoomPreviewIn(frameEl, previewEl)    { setPreviewZoom(previewZoom + 10, frameEl, previewEl); }
export function zoomPreviewOut(frameEl, previewEl)   { setPreviewZoom(previewZoom - 10, frameEl, previewEl); }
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
    if (_lastJumpPos) scrollToJumpPos(frame, preview, _lastJumpPos, { force: true });
}
