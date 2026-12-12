/**
 * Navbar / toolbar module
 *
 * - Wires up dropdown open/close behaviour
 * - Wires each menu item to its action
 * - Theme mode restore (light/dark)
 * - Output console toggle
 * - Resizable split panel
 */

import { setBtnIcon } from './structures.js';

// ## Dropdown behaviour ############################################

export function initToolbar() {
    initDropdowns();
    initConsoleToggle();
    initResizeHandle();
}

function initDropdowns() {
    const items = document.querySelectorAll('.menu-item');

    items.forEach(item => {
        const trigger = item.querySelector('.menu-trigger');
        if (!trigger) return;
        trigger.setAttribute('aria-haspopup', 'true');
        trigger.setAttribute('aria-expanded', 'false');

        trigger.addEventListener('click', (e) => {
            e.stopPropagation();
            const isOpen = item.classList.contains('open');
            closeAll();
            if (!isOpen) {
                openMenu(item);
                if (item.id === "structures-menu") setBtnIcon(true);
            }
        });

        // If the mouse moves to another menu item while one is open, switch immediately
        trigger.addEventListener('mouseenter', () => {
            const anyOpen = [...items].some(i => i.classList.contains('open'));
            if (anyOpen && !item.classList.contains('open')) {
                closeAll();
                openMenu(item);
            }
        });
    });

    // Close on outside click or Escape
    document.addEventListener('click', closeAll);
    document.addEventListener('keydown', e => { if (e.key === 'Escape') closeAll(); });
}

function openMenu(item) {
    item.classList.add('open');
    item.querySelector('.menu-trigger')?.setAttribute('aria-expanded', 'true');
}

function closeAll() {
    document.querySelectorAll('.menu-item.open').forEach(i => {
        i.classList.remove('open');
        i.querySelector('.menu-trigger')?.setAttribute('aria-expanded', 'false');
        if (i.id === "structures-menu") setBtnIcon(false);
    });
}

/** Close all dropdowns and optionally re-focus the editor */
export function closeDropdowns() { closeAll(); }

// ## Theme #########################################################

/**
 * Apply the saved light/dark mode.
 * Theme selection itself is handled by the theme picker: this only restores the mode used by the active theme.
 * @param {(theme: 'dark'|'light') => void} onThemeChange
 */
export function initTheme(onThemeChange) {
    const saved = localStorage.getItem('theme') === 'dark' ? 'dark' : 'light';
    document.documentElement.setAttribute('data-theme', saved);
    onThemeChange?.(saved);
}

// ## Output console ################################################

export function initConsoleToggle() {
    const btn   = document.getElementById('close-console');
    const panel = document.getElementById('output-console');
    btn?.addEventListener('click', () => hideConsole());

    // Menu item
    document.getElementById('toggle-console')?.addEventListener('click', () => {
        closeAll();
        toggleConsole();
    });
}

let _consoleErrorUnread = false;

export function toggleConsole() {
    const panel = document.getElementById('output-console');
    panel?.classList.toggle('hidden');
    if (panel && !panel.classList.contains('hidden')) _consoleErrorUnread = false;
    _refreshErrorBadge();
}

export function showConsole() {
    document.getElementById('output-console')?.classList.remove('hidden');
    _consoleErrorUnread = false;
    _refreshErrorBadge();
}

export function hideConsole() {
    document.getElementById('output-console')?.classList.add('hidden');
    _refreshErrorBadge();
}

/** Signal that error messages were written to a hidden console */
export function markConsoleErrorUnread() {
    _consoleErrorUnread = true;
    _refreshErrorBadge();
}

/** Clear the unread-error marker (e.g. after a successful compile) */
export function clearConsoleErrorUnread() {
    _consoleErrorUnread = false;
    _refreshErrorBadge();
}

function _refreshErrorBadge() {
    const panel = document.getElementById('output-console');
    const badge = document.getElementById('console-error-badge');
    if (!badge) return;
    const hidden = panel?.classList.contains('hidden') ?? true;
    badge.classList.toggle('hidden', !(_consoleErrorUnread && hidden));
}

/**
 * Write a message to the output console
 * @param {'success'|'error'|'warning'|'info'} type
 * @param {string} text
 */
const MAX_LOG_ENTRIES = 200;
export function writeToConsole(type, text) {
    const el = document.getElementById('console-content');
    if (!el) return;

    const line = document.createElement('div');
    line.className = `log-${type}`;
    line.textContent = `[${new Date().toLocaleTimeString()}] ${text}`;
    el.appendChild(line);

    // Trim AFTER append so the invariant is exactly MAX_LOG_ENTRIES (not +1).
    while (el.children.length > MAX_LOG_ENTRIES){
        el.removeChild(el.firstChild);
    }

    el.scrollTop = el.scrollHeight;
}

// ## Resizable split panel #########################################

function initResizeHandle() {
    const handle      = document.getElementById('resize-handle');
    const editorPane  = document.getElementById('editor-pane');
    const previewPane = document.getElementById('preview-pane');
    const container   = document.getElementById('main-split');
    if (!handle || !editorPane || !previewPane || !container) return;

    let dragging = false;
    let startX   = 0;
    let startEditorWidth = 0;

    function stopDrag() {
        if (!dragging) return;
        dragging = false;
        handle.classList.remove('dragging');
        document.body.classList.remove('resizing');
    }

    handle.addEventListener('mousedown', (e) => {
        dragging = true;
        startX = e.clientX;
        startEditorWidth = editorPane.getBoundingClientRect().width;
        handle.classList.add('dragging');
        document.body.classList.add('resizing');
        e.preventDefault();
    });

    document.addEventListener('mousemove', (e) => {
        if (!dragging) return;
        const totalW = container.getBoundingClientRect().width;
        const delta  = e.clientX - startX;
        const newEditorW = Math.min(Math.max(startEditorWidth + delta, 200), totalW - 200);
        const pct = (newEditorW / totalW) * 100;
        editorPane.style.flex  = `0 0 ${pct}%`;
        previewPane.style.flex = `0 0 ${100 - pct}%`;
    });

    document.addEventListener('mouseup', stopDrag);
    window.addEventListener('blur', stopDrag);

    // Keyboard: the arrow keys move the split by 2% (role="separator").
    handle.addEventListener('keydown', (e) => {
        if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
        e.preventDefault();
        const totalW = container.getBoundingClientRect().width;
        if (totalW <= 0) return;
        const current = (editorPane.getBoundingClientRect().width / totalW) * 100;
        const minPct = Math.min(50, (200 / totalW) * 100);
        const step = e.key === 'ArrowLeft' ? -2 : 2;
        const pct = Math.min(Math.max(current + step, minPct), 100 - minPct);
        editorPane.style.flex  = `0 0 ${pct}%`;
        previewPane.style.flex = `0 0 ${100 - pct}%`;
        handle.setAttribute('aria-valuenow', String(Math.round(pct)));
    });
}
