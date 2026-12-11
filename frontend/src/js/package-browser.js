/**
 * package-browser.js
 *  Browser of the Typst Universe packages (Edit menu, command palette): the
 *  official index, searched by name, keyword, category and description.
 *  "Insert import" writes `#import "@preview/name:version": *` at the cursor.
 *
 *  The index comes from the backend (`package_index`), which keeps it in the
 *  app cache for a day and falls back to that copy when offline.
 */

import { t } from '../i18n/index.js';
import { openModal } from './modal.js';

/** Backend call, looked up at call time (`withGlobalTauri`). */
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

/** Packages rendered at once: past that, the search must be refined. */
export const MAX_SHOWN = 100;
const DEBOUNCE_MS = 120;

/** The import line of `name` at `version`. */
export function importLine(name, version) {
    return `#import "@preview/${name}:${version}": *`;
}

/** Page of a package on Typst Universe. */
export function universeUrl(name) {
    return `https://typst.app/universe/package/${encodeURIComponent(name)}`;
}

/**
 * Packages matching `query`, best first. Every word of the query must appear
 * in the name, a keyword, a category or the description. The name counts
 * most. Without a query: the most recently updated first.
 * @param {Array<{name: string, description: string, keywords: string[], categories: string[], updated_at: number|null}>} packages
 * @param {string} query
 */
export function filterPackages(packages, query) {
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) {
        return [...packages].sort((a, b) => (b.updated_at ?? 0) - (a.updated_at ?? 0));
    }
    const scored = [];
    for (const pkg of packages) {
        const name = pkg.name.toLowerCase();
        const keywords = (pkg.keywords ?? []).map(k => k.toLowerCase());
        const categories = (pkg.categories ?? []).map(c => c.toLowerCase());
        const description = (pkg.description ?? '').toLowerCase();
        let score = 0;
        let all = true;
        for (const word of words) {
            let best = 0;
            if (name === word) best = 100;
            else if (name.startsWith(word)) best = 80;
            else if (name.includes(word)) best = 60;
            else if (keywords.some(k => k === word)) best = 50;
            else if (keywords.some(k => k.includes(word))) best = 40;
            else if (categories.some(c => c.includes(word))) best = 30;
            else if (description.includes(word)) best = 20;
            if (!best) { all = false; break; }
            score += best;
        }
        if (all) scored.push({ pkg, score });
    }
    scored.sort((a, b) => b.score - a.score || a.pkg.name.localeCompare(b.pkg.name));
    return scored.map(s => s.pkg);
}

function button(className, label, onClick) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = className;
    btn.textContent = label;
    btn.addEventListener('click', onClick);
    return btn;
}

/**
 * One package of the list.
 * @param {object} pkg
 * @param {(text: string, name: string) => void} onInsert
 * @param {(url: string) => void} openUrl
 */
export function packageItem(pkg, onInsert, openUrl) {
    const li = document.createElement('li');
    li.className = 'package-item';
    li.dataset.name = pkg.name;

    const head = document.createElement('div');
    head.className = 'package-head';
    const name = document.createElement('strong');
    name.className = 'package-name';
    name.textContent = pkg.name;
    const version = document.createElement('select');
    version.className = 'package-version';
    version.setAttribute('aria-label', t('packages.version'));
    for (const v of pkg.versions?.length ? pkg.versions : [pkg.version]) {
        const option = document.createElement('option');
        option.value = v;
        option.textContent = v;
        version.appendChild(option);
    }
    head.append(name, version);
    if (pkg.template) {
        const badge = document.createElement('span');
        badge.className = 'package-badge';
        badge.textContent = t('packages.template');
        head.appendChild(badge);
    }
    const local = document.createElement('span');
    local.className = 'package-badge package-local';
    local.hidden = true;
    head.appendChild(local);

    const description = document.createElement('p');
    description.className = 'package-description';
    description.textContent = pkg.description;

    const meta = document.createElement('div');
    meta.className = 'package-meta';
    meta.textContent = [
        (pkg.authors ?? []).map(a => a.replace(/\s*<[^>]*>/g, '')).join(', '),
        pkg.license,
        (pkg.keywords ?? []).join(' · '),
    ].filter(Boolean).join('  ·  ');

    const actions = document.createElement('div');
    actions.className = 'package-actions';
    actions.append(
        button('btn package-insert', t('packages.insert'), () => onInsert(importLine(pkg.name, version.value), pkg.name)),
        button('btn package-link', t('packages.universe'), () => openUrl(universeUrl(pkg.name))),
    );
    const repo = pkg.repository ?? pkg.homepage;
    if (repo && /^https:\/\//.test(repo)) {
        actions.appendChild(button('btn package-link', t('packages.repository'), () => openUrl(repo)));
    }

    li.append(head, description, meta, actions);
    return li;
}

/** Status line of a loaded index. */
export function summary(index, shown, total) {
    const parts = [];
    parts.push(shown < total
        ? t('packages.count', { shown, total })
        : t('packages.count_all', { total }));
    if (index?.stale && index.fetched_at != null) {
        parts.push(t('packages.stale', { date: new Date(index.fetched_at * 1000).toLocaleDateString() }));
    }
    return parts.join('  ·  ');
}

/**
 * Opens the package browser.
 * @param {object} opts
 * @param {(text: string) => void} opts.onInsert Writes the import line in the editor
 * @param {(url: string) => void} [opts.openUrl]
 */
export function openPackageBrowser({ onInsert, openUrl = (url) => window.__TAURI__?.opener?.openUrl?.(url) }) {
    const body = document.createElement('div');
    body.className = 'package-browser';

    const row = document.createElement('div');
    row.className = 'project-search-row';
    const input = document.createElement('input');
    input.type = 'search';
    input.className = 'project-search-input package-search';
    input.placeholder = t('packages.search');
    input.setAttribute('aria-label', t('packages.search'));
    input.spellcheck = false;
    const refresh = button('project-search-toggle package-refresh', '↻', () => load(true));
    refresh.title = t('packages.refresh');
    refresh.setAttribute('aria-label', t('packages.refresh'));
    row.append(input, refresh);

    const status = document.createElement('div');
    status.className = 'project-search-status';
    status.setAttribute('role', 'status');
    const list = document.createElement('ul');
    list.className = 'package-list';
    body.append(row, status, list);

    const modal = openModal({ title: t('packages.title'), body, width: '720px' });
    let index = null;
    let timer = null;
    let loadSeq = 0;

    const insert = (text, name) => {
        modal.close();
        onInsert(text, name);
    };

    const markLocal = async (items) => {
        for (const li of items) {
            let versions = [];
            try {
                versions = await invoke('package_local_versions', { name: li.dataset.name });
            } catch { /* not shown */ }
            const badge = li.querySelector('.package-local');
            if (versions?.length && badge) {
                badge.textContent = t('packages.local', { versions: versions.join(', ') });
                badge.hidden = false;
            }
        }
    };

    const render = () => {
        if (!index) return;
        const found = filterPackages(index.packages, input.value);
        const shown = found.slice(0, MAX_SHOWN);
        list.replaceChildren(...shown.map(pkg => packageItem(pkg, insert, openUrl)));
        if (found.length > shown.length) {
            const more = document.createElement('li');
            more.className = 'package-more';
            more.textContent = t('packages.more', { count: found.length - shown.length });
            list.appendChild(more);
        }
        if (!found.length) {
            const none = document.createElement('li');
            none.className = 'package-more';
            none.textContent = t('packages.none');
            list.appendChild(none);
        }
        status.textContent = summary(index, shown.length, found.length);
        markLocal([...list.querySelectorAll('.package-item')].slice(0, 30));
    };

    async function load(force) {
        const mine = ++loadSeq;
        status.textContent = t('packages.loading');
        refresh.disabled = true;
        try {
            const result = await invoke('package_index', { refresh: force });
            if (mine !== loadSeq) return;
            index = result;
            render();
        } catch (e) {
            if (mine !== loadSeq) return;
            status.textContent = t('packages.error', { error: String(e) });
        } finally {
            if (mine === loadSeq) refresh.disabled = false;
        }
    }

    input.addEventListener('input', () => {
        clearTimeout(timer);
        timer = setTimeout(render, DEBOUNCE_MS);
    });

    input.focus();
    load(false);
    return modal;
}
