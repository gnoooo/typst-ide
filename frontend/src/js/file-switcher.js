/**
 * File switcher: toolbar dropdown choosing the project file shown in the
 * editor (`Ctrl+P`).
 *
 * Lists the project's `.typ` files (main file first, tagged), marks the one in
 * the editor, files with unsaved changes (●) and files the last compile
 * reported errors in. Typing filters the list; arrows + Enter pick a file.
 * The preview compiles the main file whatever is shown, unless the "preview
 * the open file alone" option is checked (the eye marks the previewed file).
 * Hidden while no project is open.
 */

import { t } from '../i18n/index.js';
import { showToast } from './toast.js';
import { getCurrentProject, onProjectChange, onSaved } from './project.js';
import { closeDropdowns } from './toolbar.js';
import {
    getActivePath,
    getMainPath,
    getErrorPaths,
    getPreviewPath,
    isDirty,
    isPreviewFollowingActive,
    onActiveFileChange,
    onPreviewTargetChange,
    openFile,
    setPreviewFollowsActive,
} from './workspace.js';
import { getEditor } from './editor.js';

const els = () => ({
    root: document.getElementById('file-switcher'),
    trigger: document.getElementById('file-switcher-btn'),
    name: document.getElementById('file-switcher-name'),
    dot: document.getElementById('file-switcher-dot'),
    dropdown: document.getElementById('file-switcher-dropdown'),
    input: document.getElementById('file-switcher-input'),
    list: document.getElementById('file-switcher-list'),
    manage: document.getElementById('file-switcher-manage'),
    previewToggle: document.getElementById('file-switcher-preview-toggle'),
    previewIcon: document.getElementById('file-switcher-preview-icon'),
});

/** Project-relative paths of the project's `.typ` files (last listing). */
let _paths = [];
/** Index of the highlighted row in the filtered list. */
let _highlight = 0;
/** Rows currently shown (filtered). */
let _shown = [];
/** Bumped by every listing, so a slow one never overrides a newer one. */
let _listSeq = 0;

/**
 * `.typ` files of a `list_directory` result, main file first, then by path.
 * @param {Array<{relative_path: string, is_dir: boolean, extension?: string}>} entries
 * @param {string|null} mainPath
 */
export function typFiles(entries, mainPath) {
    return entries
        .filter(e => !e.is_dir && (e.extension === 'typ' || e.relative_path.endsWith('.typ')))
        .map(e => e.relative_path)
        .sort((a, b) => {
            if (a === mainPath) return -1;
            if (b === mainPath) return 1;
            // Root files before subfolders, then alphabetical.
            const da = a.split('/').length, db = b.split('/').length;
            return da !== db ? da - db : a.localeCompare(b);
        });
}

/**
 * Paths matching `filter` (case-insensitive, every word must appear).
 * @param {string[]} paths
 * @param {string} filter
 */
export function filterPaths(paths, filter) {
    const words = String(filter ?? '').toLowerCase().split(/\s+/).filter(Boolean);
    if (words.length === 0) return paths;
    return paths.filter(p => words.every(w => p.toLowerCase().includes(w)));
}

function isOpen() {
    return els().root?.classList.contains('open') ?? false;
}

/** Updates the toolbar button: file name, unsaved dot, visibility. */
export function updateSwitcherButton() {
    const { root, name, dot, trigger, previewToggle, previewIcon } = els();
    if (!root) return;
    const project = getCurrentProject();
    root.hidden = !project;
    if (!project) return;
    const active = getActivePath() ?? project.typFile;
    if (name) name.textContent = active.split('/').pop();
    if (trigger) trigger.title = `${t('switcher.title')}\n${active}`;
    // Hashing the buffer is fine here: called on file switches only, the
    // edits/saves in between toggle the dot directly (see initFileSwitcher).
    if (dot) dot.hidden = !isDirty(active);
    root.classList.toggle('file-switcher--other', active !== getMainPath());
    if (previewToggle) previewToggle.checked = isPreviewFollowingActive();
    // The preview shows the open file instead of the main file.
    if (previewIcon) previewIcon.hidden = getPreviewPath() === getMainPath();
}

function row(path, index) {
    const main = getMainPath();
    const active = getActivePath();
    const errors = getErrorPaths();

    const li = document.createElement('li');
    li.setAttribute('role', 'option');
    li.dataset.path = path;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'file-switcher-row';
    if (path === active) btn.classList.add('is-active');
    if (index === _highlight) btn.classList.add('is-highlighted');

    const icon = document.createElement('span');
    icon.className = 'material-symbols-outlined file-switcher-row-icon';
    icon.textContent = path === active ? 'check' : 'description';
    btn.appendChild(icon);

    const label = document.createElement('span');
    label.className = 'file-switcher-row-label';
    const slash = path.lastIndexOf('/');
    if (slash !== -1) {
        const dir = document.createElement('span');
        dir.className = 'file-switcher-row-dir';
        dir.textContent = path.slice(0, slash + 1);
        label.appendChild(dir);
    }
    label.appendChild(document.createTextNode(path.slice(slash + 1)));
    btn.appendChild(label);

    const badges = document.createElement('span');
    badges.className = 'file-switcher-row-badges';
    if (path === getPreviewPath()) {
        const eye = document.createElement('span');
        eye.className = 'material-symbols-outlined file-switcher-preview-mark';
        eye.textContent = 'visibility';
        eye.title = t('switcher.preview_target');
        badges.appendChild(eye);
    }
    if (path === main) {
        const tag = document.createElement('span');
        tag.className = 'file-switcher-main-tag';
        tag.textContent = t('switcher.main_tag');
        tag.title = t('switcher.main_hint');
        badges.appendChild(tag);
    }
    if (errors.has(path)) {
        const err = document.createElement('span');
        err.className = 'material-symbols-outlined file-switcher-error';
        err.textContent = 'error';
        err.title = t('switcher.has_errors');
        badges.appendChild(err);
    }
    if (isDirty(path)) {
        const dot = document.createElement('span');
        dot.className = 'file-switcher-dot';
        dot.textContent = '●';
        dot.title = t('switcher.unsaved');
        badges.appendChild(dot);
    }
    btn.appendChild(badges);

    btn.addEventListener('click', (e) => {
        e.stopPropagation();
        pick(path);
    });
    btn.addEventListener('mousemove', () => {
        if (_highlight === index) return;
        _highlight = index;
        renderList();
    });
    li.appendChild(btn);
    return li;
}

function message(key, params) {
    const li = document.createElement('li');
    li.className = 'file-switcher-message';
    li.textContent = t(key, params);
    return li;
}

function renderList() {
    const { list, input } = els();
    if (!list) return;
    _shown = filterPaths(_paths, input?.value ?? '');
    if (_highlight >= _shown.length) _highlight = Math.max(0, _shown.length - 1);
    list.replaceChildren();
    if (_paths.length === 0) {
        list.appendChild(message('switcher.empty'));
        return;
    }
    if (_shown.length === 0) {
        list.appendChild(message('switcher.no_results'));
        return;
    }
    _shown.forEach((path, i) => list.appendChild(row(path, i)));
    list.querySelector('.is-highlighted')?.scrollIntoView?.({ block: 'nearest' });
}

async function refreshList() {
    const project = getCurrentProject();
    const { list } = els();
    if (!project || !list) return;
    const seq = ++_listSeq;
    if (_paths.length === 0) {
        list.replaceChildren(message('switcher.loading'));
    }
    try {
        const entries = await window.__TAURI__.core.invoke('list_directory', { dirPath: project.path });
        if (seq !== _listSeq || getCurrentProject() !== project) return;
        _paths = typFiles(entries, getMainPath());
    } catch (err) {
        if (seq !== _listSeq) return;
        list.replaceChildren(message('switcher.list_error', { error: err }));
        return;
    }
    // Keep the open file highlighted when the dropdown opens.
    const active = filterPaths(_paths, els().input?.value ?? '').indexOf(getActivePath());
    _highlight = active === -1 ? 0 : active;
    renderList();
}

/** Opens the dropdown (Ctrl+P), like a click on its button. */
export function openSwitcher() {
    const { root, input } = els();
    if (!root || root.hidden) return;
    if (isOpen()) {
        input?.focus();
        return;
    }
    closeDropdowns();
    root.classList.add('open');
}

/** The dropdown just opened (click, hover from another menu, Ctrl+P). */
function onOpened() {
    const { input } = els();
    if (input) {
        input.value = '';
        // After the click that opened it has finished propagating.
        setTimeout(() => input.focus(), 0);
    }
    refreshList();
}

async function pick(path) {
    closeDropdowns();
    const opened = await openFile(path);
    if (opened) getEditor()?.focus();
}

function onKeydown(e) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        if (_shown.length === 0) return;
        const step = e.key === 'ArrowDown' ? 1 : -1;
        _highlight = (_highlight + step + _shown.length) % _shown.length;
        renderList();
    } else if (e.key === 'Enter') {
        e.preventDefault();
        const path = _shown[_highlight];
        if (path) pick(path);
    } else if (e.key === 'Escape') {
        closeDropdowns();
        getEditor()?.focus();
    }
}

/** Wires the dropdown. Call once, after initToolbar (dropdown behaviour). */
export function initFileSwitcher() {
    const { root, trigger, dropdown, input, manage, previewToggle } = els();
    if (!root || !trigger) return;

    // initToolbar opens it (click, or hover while another menu is open) by
    // toggling `.open`: fill the list whenever it becomes open.
    let wasOpen = false;
    new MutationObserver(() => {
        const open = isOpen();
        if (open && !wasOpen) onOpened();
        wasOpen = open;
    }).observe(root, { attributes: true, attributeFilter: ['class'] });
    // Clicks inside (search field, rows) must not reach the document handler
    // that closes every dropdown.
    dropdown?.addEventListener('click', (e) => e.stopPropagation());
    input?.addEventListener('input', () => {
        _highlight = 0;
        renderList();
    });
    input?.addEventListener('keydown', onKeydown);
    previewToggle?.addEventListener('change', () => {
        setPreviewFollowsActive(previewToggle.checked);
    });
    manage?.addEventListener('click', () => {
        closeDropdowns();
        import('./manage_files/index.js')
            .then((m) => m.openFileManager())
            .catch((e) => showToast('error', t('error.module_load', { error: String(e) })));
    });

    onProjectChange(() => {
        _paths = [];
        updateSwitcherButton();
    });
    onActiveFileChange(() => updateSwitcherButton());
    onPreviewTargetChange(() => {
        updateSwitcherButton();
        if (isOpen()) renderList();
    });
    // Unsaved dot of the file in the editor: shown on edits, hidden once the
    // autosave wrote that file.
    getEditor()?.onDidChangeModelContent(() => {
        const { dot } = els();
        if (dot && getCurrentProject()) dot.hidden = false;
    });
    onSaved(({ path }) => {
        const project = getCurrentProject();
        const { dot } = els();
        if (dot && project && path === `${project.path}/${getActivePath()}`) dot.hidden = true;
    });
    updateSwitcherButton();
}
