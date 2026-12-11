/**
 * project-search.js
 *  Search in all the files of the project (Ctrl+Shift+F, Edit menu): a dialog
 *  with the query, a case toggle and the matches grouped by file. Choosing a
 *  match opens its file and selects it in the editor.
 *
 *  The search runs on the files on disk (backend `search_in_project`): the
 *  pending autosave is written first so the file in the editor is current.
 */

import { t } from '../i18n/index.js';
import { openModal, showConfirm } from './modal.js';
import { showToast } from './toast.js';
import { getCurrentProject, flushPendingSave } from './project.js';

/** Backend call, looked up at call time (`withGlobalTauri`). */
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

const DEBOUNCE_MS = 250;
const MIN_QUERY = 2;

/**
 * Hits grouped by file, in the order of the results.
 * @param {Array<{path: string}>} hits
 * @returns {Array<{path: string, hits: Array<object>}>}
 */
export function groupByFile(hits) {
    const groups = new Map();
    for (const hit of hits) {
        if (!groups.has(hit.path)) groups.set(hit.path, []);
        groups.get(hit.path).push(hit);
    }
    return [...groups].map(([path, list]) => ({ path, hits: list }));
}

/** DOM of a preview line with the match highlighted (text only, no HTML). */
function previewEl(hit) {
    const line = document.createElement('span');
    line.className = 'project-search-preview';
    const chars = [...hit.preview];
    const mark = document.createElement('mark');
    mark.textContent = chars.slice(hit.preview_start, hit.preview_end).join('');
    line.append(
        chars.slice(0, hit.preview_start).join(''),
        mark,
        chars.slice(hit.preview_end).join(''),
    );
    return line;
}

/** Small icon button replacing a match or a file. */
function replaceButton(label, onClick) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'project-search-replace-one';
    btn.title = label;
    btn.setAttribute('aria-label', label);
    btn.textContent = '⇄';
    btn.addEventListener('click', (e) => {
        e.stopPropagation();
        onClick();
    });
    return btn;
}

/**
 * Renders the results into `list`.
 * @param {HTMLElement} list
 * @param {{hits: Array<object>, truncated: boolean}} results
 * @param {(hit: object) => void} onChoose
 * @param {{file: (path: string) => void, hit: (hit: object) => void}|null} [onReplace]
 *   Replace buttons, shown in replace mode only.
 */
export function renderResults(list, results, onChoose, onReplace = null) {
    list.replaceChildren();
    const groups = groupByFile(results.hits);
    for (const group of groups) {
        const header = document.createElement('li');
        header.className = 'project-search-file';
        header.textContent = group.path;
        const count = document.createElement('span');
        count.className = 'project-search-count';
        count.textContent = String(group.hits.length);
        header.appendChild(count);
        if (onReplace) header.appendChild(replaceButton(t('search.replace_file'), () => onReplace.file(group.path)));
        list.appendChild(header);
        for (const hit of group.hits) {
            const item = document.createElement('li');
            const btn = document.createElement('button');
            btn.type = 'button';
            btn.className = 'project-search-hit';
            const lineNo = document.createElement('span');
            lineNo.className = 'project-search-line';
            lineNo.textContent = String(hit.line);
            btn.append(lineNo, previewEl(hit));
            btn.addEventListener('click', () => onChoose(hit));
            item.className = 'project-search-item';
            item.appendChild(btn);
            if (onReplace) item.appendChild(replaceButton(t('search.replace_hit'), () => onReplace.hit(hit)));
            list.appendChild(item);
        }
    }
}

/** Status text under the query. */
export function summary(results, query) {
    if ([...query].length < MIN_QUERY) return t('search.hint');
    const files = groupByFile(results.hits).length;
    if (files === 0) return t('search.none');
    const key = results.truncated ? 'search.count_truncated' : 'search.count';
    return t(key, { hits: results.hits.length, files });
}

/**
 * Opens the search dialog.
 * @param {object} opts
 * @param {string} [opts.initial] Query to start with (the editor selection)
 * @param {(hit: {path: string, line: number, column: number, length: number}) => void} opts.onReveal
 * @param {(files: Array<{path: string, content: string}>) => void} [opts.onReplaced]
 *   Called with the new content of the replaced files that are open.
 * @param {() => string[]} [opts.getOpenPaths] Project-relative open files
 */
export function openProjectSearch({ initial = '', onReveal, onReplaced = () => {}, getOpenPaths = () => [] }) {
    if (!getCurrentProject()) {
        showToast('info', t('search.no_project'));
        return null;
    }
    const body = document.createElement('div');
    body.className = 'project-search';

    const row = document.createElement('div');
    row.className = 'project-search-row';
    const input = document.createElement('input');
    input.type = 'search';
    input.className = 'project-search-input';
    input.placeholder = t('search.placeholder');
    input.setAttribute('aria-label', t('search.placeholder'));
    input.spellcheck = false;
    input.value = initial.includes('\n') ? '' : initial;
    const caseLabel = document.createElement('label');
    caseLabel.className = 'menu-checkbox project-search-case';
    caseLabel.title = t('search.match_case');
    const caseBox = document.createElement('input');
    caseBox.type = 'checkbox';
    caseLabel.append(caseBox, 'Aa');
    const toggle = document.createElement('button');
    toggle.type = 'button';
    toggle.className = 'project-search-toggle';
    toggle.title = t('search.toggle_replace');
    toggle.setAttribute('aria-label', t('search.toggle_replace'));
    toggle.setAttribute('aria-expanded', 'false');
    toggle.textContent = '⇄';
    row.append(input, caseLabel, toggle);

    const replaceRow = document.createElement('div');
    replaceRow.className = 'project-search-row project-search-replace-row';
    replaceRow.hidden = true;
    const replaceInput = document.createElement('input');
    replaceInput.type = 'text';
    replaceInput.className = 'project-search-input project-search-replacement';
    replaceInput.placeholder = t('search.replace_placeholder');
    replaceInput.setAttribute('aria-label', t('search.replace_placeholder'));
    replaceInput.spellcheck = false;
    const replaceAll = document.createElement('button');
    replaceAll.type = 'button';
    replaceAll.className = 'project-search-replace-all';
    replaceAll.textContent = t('search.replace_all');
    replaceAll.disabled = true;
    replaceRow.append(replaceInput, replaceAll);

    const status = document.createElement('div');
    status.className = 'project-search-status';
    status.setAttribute('role', 'status');
    const list = document.createElement('ul');
    list.className = 'project-search-results';
    body.append(row, replaceRow, status, list);

    const modal = openModal({ title: t('search.title'), body, width: '640px' });
    let timer = null;
    let seq = 0;
    let last = { hits: [], truncated: false };
    let lastQuery = '';
    let replacing = false;

    const choose = (hit) => {
        modal.close();
        onReveal(hit);
    };
    const replaceMode = () => !replaceRow.hidden;
    const render = () => {
        renderResults(list, last, choose, replaceMode() ? { file: replaceFile, hit: replaceHit } : null);
        replaceAll.disabled = replacing || !last.hits.length;
    };

    /**
     * Replaces `targets` (`{path, line?, column?}`), reports the outcome,
     * hands the open files their new content and searches again.
     */
    const replace = async (targets) => {
        if (replacing || !targets.length) return;
        replacing = true;
        render();
        try {
            if (!(await flushPendingSave())) {
                showToast('error', t('search.replace_save_first'));
                return;
            }
            const result = await invoke('replace_in_project', {
                query: lastQuery,
                replacement: replaceInput.value,
                caseSensitive: caseBox.checked,
                targets,
            });
            const open = new Set(getOpenPaths());
            const changed = result.files.filter(f => open.has(f.path));
            const contents = [];
            for (const file of changed) {
                const project = getCurrentProject();
                if (!project) break;
                try {
                    const content = await invoke('read_file', { path: `${project.path}/${file.path}` });
                    contents.push({ path: file.path, content });
                } catch (e) {
                    console.warn('[replace] reload failed', file.path, e);
                }
            }
            onReplaced(contents);
            const count = result.files.reduce((n, f) => n + f.count, 0);
            if (result.failed.length) {
                showToast('error', t('search.replace_failed', { files: result.failed.map(f => f.path).join(', ') }));
            }
            if (count) showToast('success', t('search.replace_done', { count, files: result.files.length }));
        } catch (e) {
            console.warn('[replace] failed', e);
            showToast('error', t('search.replace_failed', { files: String(e) }));
        } finally {
            replacing = false;
            await run();
        }
    };
    const replaceHit = (hit) => replace([{ path: hit.path, line: hit.line, column: hit.column }]);
    const replaceFile = (path) => replace([{ path }]);
    const replaceEverywhere = async () => {
        const files = groupByFile(last.hits).map(g => g.path);
        if (!files.length) return;
        const ok = await showConfirm({
            title: t('search.replace_all'),
            message: t(last.truncated ? 'search.replace_confirm_truncated' : 'search.replace_confirm', {
                query: lastQuery,
                replacement: replaceInput.value,
                files: files.length,
            }),
            confirmLabel: t('search.replace_all'),
        });
        if (ok) await replace(files.map(path => ({ path })));
    };
    const run = async () => {
        const query = input.value;
        const mine = ++seq;
        if ([...query].length < MIN_QUERY) {
            last = { hits: [], truncated: false };
            lastQuery = query;
            render();
            status.textContent = summary(last, query);
            return;
        }
        await flushPendingSave();
        let results;
        let error = null;
        try {
            results = await invoke('search_in_project', { query, caseSensitive: caseBox.checked });
        } catch (e) {
            console.warn('[search] failed', e);
            results = { hits: [], truncated: false };
            error = String(e);
        }
        if (mine !== seq) return; // a newer query is on its way
        last = results;
        lastQuery = query;
        render();
        status.textContent = error ? t('search.error', { error }) : summary(results, query);
    };
    const schedule = () => {
        clearTimeout(timer);
        timer = setTimeout(run, DEBOUNCE_MS);
    };

    input.addEventListener('input', schedule);
    caseBox.addEventListener('change', run);
    toggle.addEventListener('click', () => {
        replaceRow.hidden = !replaceRow.hidden;
        toggle.setAttribute('aria-expanded', String(replaceMode()));
        toggle.classList.toggle('active', replaceMode());
        render();
        if (replaceMode()) replaceInput.focus();
    });
    replaceAll.addEventListener('click', replaceEverywhere);
    input.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' && last.hits.length) {
            e.preventDefault();
            choose(last.hits[0]);
        } else if (e.key === 'ArrowDown') {
            e.preventDefault();
            list.querySelector('.project-search-hit')?.focus();
        }
    });
    list.addEventListener('keydown', (e) => {
        if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
        const buttons = [...list.querySelectorAll('.project-search-hit')];
        const i = buttons.indexOf(document.activeElement);
        if (i === -1) return;
        e.preventDefault();
        if (e.key === 'ArrowUp' && i === 0) input.focus();
        else buttons[Math.min(buttons.length - 1, Math.max(0, i + (e.key === 'ArrowDown' ? 1 : -1)))].focus();
    });

    input.focus();
    input.select();
    run();
    return modal;
}
