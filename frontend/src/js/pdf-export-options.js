/**
 * pdf-export-options.js
 *  Options of the PDF export (File > PDF export options…): a PDF/A archive
 *  standard, PDF/UA-1 accessibility, and the pages to export.
 *
 *  The standards are a property of the document: they are remembered per
 *  project. The pages are a one-off need: they last until the app closes, so
 *  a forgotten range cannot silently cut a later export.
 *  The backend (`check_pdf_export`) validates the options: Typst decides
 *  which standards can be combined and how pages are written.
 */

import { t } from '../i18n/index.js';
import { openModal } from './modal.js';

/** Backend call, looked up at call time (`withGlobalTauri`). */
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

/** PDF/A levels offered, most common first (Typst names, see `--pdf-standard`). */
export const ARCHIVE_STANDARDS = [
    'a-2b', 'a-2u', 'a-2a', 'a-3b', 'a-3u', 'a-3a', 'a-4', 'a-4f', 'a-4e', 'a-1b', 'a-1a',
];

/** @typedef {{ archive: string, ua: boolean, pages: string }} PdfExportChoice */

/** The choice of a project that never set one: a plain PDF of every page. */
const DEFAULT_CHOICE = Object.freeze({ archive: '', ua: false, pages: '' });

const standardsKey = (projectPath) => `pdf-export-standards:${projectPath ?? ''}`;
const pagesKey = (projectPath) => `pdf-export-pages:${projectPath ?? ''}`;

/**
 * The export options of the project at `projectPath` (null: no project).
 * @param {string|null} projectPath
 * @returns {PdfExportChoice}
 */
export function loadPdfExportChoice(projectPath) {
    const choice = { ...DEFAULT_CHOICE };
    try {
        const saved = JSON.parse(localStorage.getItem(standardsKey(projectPath)) ?? 'null');
        if (saved && typeof saved === 'object') {
            if (ARCHIVE_STANDARDS.includes(saved.archive)) choice.archive = saved.archive;
            choice.ua = saved.ua === true;
        }
        choice.pages = sessionStorage.getItem(pagesKey(projectPath)) ?? '';
    } catch { /* storage unavailable or corrupted: the defaults */ }
    return choice;
}

/**
 * Remembers `choice` for the project at `projectPath`.
 * @param {string|null} projectPath
 * @param {PdfExportChoice} choice
 */
export function savePdfExportChoice(projectPath, choice) {
    try {
        if (choice.archive || choice.ua) {
            localStorage.setItem(standardsKey(projectPath),
                JSON.stringify({ archive: choice.archive, ua: choice.ua }));
        } else {
            localStorage.removeItem(standardsKey(projectPath));
        }
        if (choice.pages.trim()) sessionStorage.setItem(pagesKey(projectPath), choice.pages.trim());
        else sessionStorage.removeItem(pagesKey(projectPath));
    } catch { /* storage unavailable: the choice is lost */ }
}

/**
 * The `pdf` argument of `export_pdf` and `check_pdf_export`.
 * @param {PdfExportChoice} choice
 * @returns {{ standards: string[], pages: string }}
 */
export function pdfExportArgument(choice) {
    const standards = [];
    if (choice.archive) standards.push(choice.archive);
    if (choice.ua) standards.push('ua-1');
    return { standards, pages: choice.pages.trim() };
}

/** `PDF/A-2b` for `a-2b`. */
export function standardLabel(id) {
    const [kind, level] = id.split('-');
    return `PDF/${kind.toUpperCase()}-${level}`;
}

/**
 * Short text of the options that change the PDF (`PDF/A-2b, PDF/UA-1, pages
 * 1-3`), empty for a plain PDF of every page.
 * @param {PdfExportChoice} choice
 */
export function describePdfExport(choice) {
    const parts = pdfExportArgument(choice).standards.map(standardLabel);
    if (choice.pages.trim()) parts.push(t('pdf_options.summary_pages', { pages: choice.pages.trim() }));
    return parts.join(', ');
}

/** A labelled field with a hint under it. */
function field(labelText, control, hintText) {
    const label = document.createElement('label');
    label.className = 'ide-modal-label';
    label.append(labelText, control);
    if (hintText) {
        const hint = document.createElement('span');
        hint.className = 'pdf-options-hint';
        hint.textContent = hintText;
        label.append(hint);
    }
    return label;
}

/**
 * Opens the options dialog of the project at `projectPath`. Resolves to the
 * saved choice and whether to export now, or null when cancelled.
 * @param {string|null} projectPath
 * @returns {Promise<{ choice: PdfExportChoice, exportNow: boolean } | null>}
 */
export function openPdfExportOptions(projectPath) {
    const current = loadPdfExportChoice(projectPath);
    const body = document.createElement('div');
    body.className = 'pdf-options';

    const archive = document.createElement('select');
    archive.className = 'ide-modal-input pdf-options-archive';
    const none = new Option(t('pdf_options.archive_none'), '');
    archive.append(none, ...ARCHIVE_STANDARDS.map(id => new Option(standardLabel(id), id)));
    archive.value = current.archive;

    const uaRow = document.createElement('label');
    uaRow.className = 'config-option-row';
    const boxWrap = document.createElement('span');
    boxWrap.className = 'checkbox-box';
    const ua = document.createElement('input');
    ua.type = 'checkbox';
    ua.className = 'pdf-options-ua';
    ua.checked = current.ua;
    const check = document.createElement('span');
    check.className = 'material-symbols-outlined checkbox-check';
    check.textContent = 'check';
    boxWrap.append(ua, check);
    const uaText = document.createElement('span');
    uaText.className = 'config-option-label';
    uaText.textContent = t('pdf_options.ua');
    uaRow.append(boxWrap, uaText);
    const uaHint = document.createElement('span');
    uaHint.className = 'pdf-options-hint';
    uaHint.textContent = t('pdf_options.ua_hint');

    const pages = document.createElement('input');
    pages.type = 'text';
    pages.className = 'ide-modal-input pdf-options-pages';
    pages.placeholder = t('pdf_options.pages_all');
    pages.autocomplete = 'off';
    pages.spellcheck = false;
    pages.maxLength = 200;
    pages.value = current.pages;

    const error = document.createElement('div');
    error.className = 'ide-modal-error';
    error.setAttribute('role', 'alert');

    body.append(
        field(t('pdf_options.archive'), archive, t('pdf_options.archive_hint')),
        uaRow,
        uaHint,
        field(t('pdf_options.pages'), pages, t('pdf_options.pages_hint')),
        error,
    );

    return new Promise((resolve) => {
        let settled = false;
        const finish = (value) => {
            if (settled) return;
            settled = true;
            modal.close();
            resolve(value);
        };
        const confirm = async (exportNow) => {
            const choice = { archive: archive.value, ua: ua.checked, pages: pages.value.trim() };
            try {
                await invoke('check_pdf_export', { pdf: pdfExportArgument(choice) });
            } catch (e) {
                error.textContent = String(e);
                return;
            }
            savePdfExportChoice(projectPath, choice);
            finish({ choice, exportNow });
        };
        const modal = openModal({
            title: t('pdf_options.title'),
            body,
            width: '460px',
            buttons: [
                { label: t('modal.cancel'), onClick: () => finish(null) },
                { label: t('pdf_options.save'), onClick: () => confirm(false) },
                { label: t('pdf_options.export'), primary: true, onClick: () => confirm(true) },
            ],
            onClose: () => finish(null),
        });
        for (const input of [archive, ua, pages]) {
            input.addEventListener('input', () => { error.textContent = ''; });
        }
        pages.addEventListener('keydown', (e) => {
            if (e.key === 'Enter') { e.preventDefault(); confirm(true); }
        });
        archive.focus();
    });
}
