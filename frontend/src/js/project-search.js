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
import { openModal } from './modal.js';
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

/**
 * Renders the results into `list`.
 * @param {HTMLElement} list
 * @param {{hits: Array<object>, truncated: boolean}} results
 * @param {(hit: object) => void} onChoose
 */
export function renderResults(list, results, onChoose) {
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
            item.appendChild(btn);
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
 */
export function openProjectSearch({ initial = '', onReveal }) {
    if (!getCurrentProject()) {
        showToast(t('search.no_project'), 'info');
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
    row.append(input, caseLabel);

    const status = document.createElement('div');
    status.className = 'project-search-status';
    status.setAttribute('role', 'status');
    const list = document.createElement('ul');
    list.className = 'project-search-results';
    body.append(row, status, list);

    const modal = openModal({ title: t('search.title'), body, width: '640px' });
    let timer = null;
    let seq = 0;
    let last = { hits: [], truncated: false };

    const choose = (hit) => {
        modal.close();
        onReveal(hit);
    };
    const run = async () => {
        const query = input.value;
        const mine = ++seq;
        if ([...query].length < MIN_QUERY) {
            last = { hits: [], truncated: false };
            renderResults(list, last, choose);
            status.textContent = summary(last, query);
            return;
        }
        await flushPendingSave();
        let results;
        try {
            results = await invoke('search_in_project', { query, caseSensitive: caseBox.checked });
        } catch (e) {
            console.warn('[search] failed', e);
            results = { hits: [], truncated: false };
        }
        if (mine !== seq) return; // a newer query is on its way
        last = results;
        renderResults(list, results, choose);
        status.textContent = summary(results, query);
    };
    const schedule = () => {
        clearTimeout(timer);
        timer = setTimeout(run, DEBOUNCE_MS);
    };

    input.addEventListener('input', schedule);
    caseBox.addEventListener('change', run);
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
