/**
 * outline.js
 *  Document outline of the Typst file in the editor: its headings, as Monaco
 *  document symbols. Monaco then provides the outline itself: its "Go to
 *  symbol" picker (Ctrl+Shift+H here) lists the headings, filters them as you
 *  type and jumps.
 *
 *  Headings are read from the source (`= Title`, `#heading[...]`), so the
 *  outline works without a compile and on files that do not compile.
 */

import { addTranslatedAction } from './editor-actions.js';
import * as monaco from 'monaco-editor';

/**
 * @typedef {{ level: number, title: string, line: number }} Heading
 *   `line` is 1-based.
 */

/**
 * Headings of a Typst source, in order. Lines inside raw blocks and comments
 * are skipped.
 * @param {string} text
 * @returns {Heading[]}
 */
export function headingsOf(text) {
    const headings = [];
    const lines = String(text ?? '').split('\n');
    let inRaw = false;
    let inComment = false;
    lines.forEach((raw, index) => {
        let line = raw;
        if (inComment) {
            const end = line.indexOf('*/');
            if (end === -1) return;
            inComment = false;
            line = line.slice(end + 2);
        }
        const fences = (line.match(/```/g) || []).length;
        if (inRaw) {
            if (fences % 2 === 1) inRaw = false;
            return;
        }
        if (fences % 2 === 1) {
            inRaw = true;
            return;
        }
        const open = line.lastIndexOf('/*');
        if (open !== -1 && line.indexOf('*/', open) === -1) inComment = true;

        const markup = line.match(/^\s*(=+)\s+(.+?)\s*(<[\w:.-]+>)?\s*$/);
        if (markup) {
            headings.push({ level: markup[1].length, title: clean(markup[2]), line: index + 1 });
            return;
        }
        const call = line.match(/^\s*#heading\s*(\(([^)]*)\))?\s*\[(.+)\]/);
        if (call) {
            const level = Number(call[2]?.match(/level\s*:\s*(\d+)/)?.[1] ?? 1);
            headings.push({ level, title: clean(call[3]), line: index + 1 });
        }
    });
    return headings.filter(h => h.title);
}

/** Heading text without markup signs or a trailing line comment. */
function clean(title) {
    return title
        .replace(/(^|[^:])\/\/.*$/, '$1')
        .replace(/[*_`]/g, '')
        .replace(/\s+/g, ' ')
        .trim();
}

/**
 * Nests flat headings by level, as Monaco document symbols.
 * @param {Heading[]} headings
 * @param {import('monaco-editor').editor.ITextModel} model
 */
export function toSymbols(headings, model) {
    const roots = [];
    const stack = [];
    const lastLine = model.getLineCount();
    headings.forEach((h, i) => {
        // A section runs until the next heading of the same or a higher level.
        const next = headings.slice(i + 1).find(o => o.level <= h.level);
        const endLine = next ? Math.max(h.line, next.line - 1) : lastLine;
        const symbol = {
            name: h.title,
            detail: '',
            kind: monaco.languages.SymbolKind.String,
            tags: [],
            range: new monaco.Range(h.line, 1, endLine, model.getLineMaxColumn(endLine)),
            selectionRange: new monaco.Range(h.line, 1, h.line, model.getLineMaxColumn(h.line)),
            children: [],
            level: h.level,
        };
        while (stack.length && stack[stack.length - 1].level >= h.level) stack.pop();
        (stack.length ? stack[stack.length - 1].children : roots).push(symbol);
        stack.push(symbol);
    });
    const strip = (s) => { delete s.level; s.children.forEach(strip); return s; };
    return roots.map(strip);
}

let _registered = false;

/** Registers the outline provider for the `typst` language (once). */
export function registerOutline() {
    if (_registered) return;
    _registered = true;
    monaco.languages.registerDocumentSymbolProvider('typst', {
        provideDocumentSymbols: (model) => toSymbols(headingsOf(model.getValue()), model),
    });
}

/**
 * Opens Monaco's outline picker on the editor.
 * @param {import('monaco-editor').editor.IStandaloneCodeEditor} editor
 */
export function openOutline(editor) {
    editor?.focus();
    editor?.getAction('editor.action.quickOutline')?.run();
}

/**
 * Ctrl+Shift+H ("headings") opens the outline. Monaco's own Ctrl+Shift+O is
 * taken by "Open a project" in this app.
 * @param {import('monaco-editor').editor.IStandaloneCodeEditor} editor
 * @param {string} labelKey Translation key of the label
 */
export function addOutlineAction(editor, labelKey) {
    addTranslatedAction(editor, {
        id: 'typst-outline',
        labelKey,
        keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyMod.Shift | monaco.KeyCode.KeyH],
        run: () => openOutline(editor),
    });
}
