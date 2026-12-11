/**
 * word-count.js
 *  Word and character count of the active file, shown in the editor status
 *  line (selection count when text is selected).
 *
 *  The count is made on the Typst source with the markup stripped: comments,
 *  raw blocks, math, code calls and markup signs do not count, the text inside
 *  content blocks (`#emph[...]`, `#figure(caption: [...])`) does. It is an
 *  estimate of the prose, close to what a reader would count in the PDF.
 */

import { t, getLang } from '../i18n/index.js';

const WORD = /[\p{L}\p{N}][\p{L}\p{N}\p{M}'’-]*/gu;
/** Recount at most this often while typing. */
const DEBOUNCE_MS = 300;

/**
 * Typst source with everything that is not prose removed.
 * @param {string} src
 * @returns {string}
 */
export function proseOf(src) {
    let s = String(src ?? '');
    // Raw blocks and inline raw: code samples are not prose.
    s = s.replace(/```[\s\S]*?```/g, ' ');
    s = s.replace(/`[^`\n]*`/g, ' ');
    // Comments. `//` preceded by `:` is a URL (https://), not a comment.
    s = s.replace(/\/\*[\s\S]*?\*\//g, ' ');
    s = s.replace(/(^|[^:])\/\/[^\n]*/g, '$1');
    // Math.
    s = s.replace(/\$[^$]*\$/g, ' ');
    // Code lines: set/show/let/import/include rules carry no prose.
    s = s.replace(/^[ \t]*#(set|show|let|import|include)\b[^\n]*$/gm, ' ');
    // Function calls: drop the name and the parenthesized arguments, keep the
    // content of the trailing [...] blocks (and of [...] arguments inside).
    s = stripCodeCalls(s);
    // Labels, references, escapes and markup signs.
    s = s.replace(/<[\w:.-]+>/g, ' ');
    s = s.replace(/@[\w:.-]+/g, ' ');
    s = s.replace(/\\./g, ' ');
    s = s.replace(/^[ \t]*(=+|[-+]|\/)[ \t]/gm, ' ');
    s = s.replace(/[*_[\]]/g, ' ');
    return s;
}

/**
 * Removes `#name.path(args)` calls, keeping the text of the content blocks
 * found in their arguments (`caption: [...]`) and after them (`#emph[...]`).
 */
function stripCodeCalls(s) {
    let out = '';
    let i = 0;
    while (i < s.length) {
        const ch = s[i];
        if (ch === '#' && /[\p{L}_]/u.test(s[i + 1] ?? '')) {
            // Identifier and field accesses: #text.with, #sym.arrow
            let j = i + 1;
            while (j < s.length && /[\p{L}\p{N}_.-]/u.test(s[j])) j++;
            if (s[j] === '(') {
                const end = matching(s, j, '(', ')');
                out += ' ' + contentBlocksOf(s.slice(j + 1, end)) + ' ';
                j = end + 1;
            }
            out += ' ';
            i = j;
            continue;
        }
        out += ch;
        i++;
    }
    return out;
}

/** Text of the `[...]` blocks found in a code argument list. */
function contentBlocksOf(args) {
    let out = '';
    let i = 0;
    while (i < args.length) {
        if (args[i] === '[') {
            const end = matching(args, i, '[', ']');
            out += ' ' + stripCodeCalls(args.slice(i + 1, end)) + ' ';
            i = end + 1;
        } else if (args[i] === '"') {
            // Strings in arguments are values (paths, keys), not prose.
            let j = i + 1;
            while (j < args.length && args[j] !== '"') j += args[j] === '\\' ? 2 : 1;
            i = j + 1;
        } else {
            i++;
        }
    }
    return out;
}

/** Index of the bracket closing the one at `start` (end of text if none). */
function matching(s, start, open, close) {
    let depth = 0;
    for (let i = start; i < s.length; i++) {
        if (s[i] === open) depth++;
        else if (s[i] === close && --depth === 0) return i;
    }
    return s.length;
}

/**
 * @param {string} src Typst source
 * @returns {{ words: number, chars: number }}
 */
export function countWords(src) {
    const prose = proseOf(src);
    const words = prose.match(WORD)?.length ?? 0;
    const chars = prose.replace(/\s+/g, ' ').trim().length;
    return { words, chars };
}

/** Text shown in the status line. */
export function formatCount({ words, chars }, selected = false) {
    const fmt = new Intl.NumberFormat(getLang() ?? undefined);
    const key = selected ? 'status.words_selected' : 'status.words';
    return t(key, { words: fmt.format(words), chars: fmt.format(chars) });
}

/**
 * Keeps `#word-count` up to date with the active model and the selection.
 * @param {import('monaco-editor').editor.IStandaloneCodeEditor} editor
 */
export function initWordCount(editor) {
    const el = document.getElementById('word-count');
    if (!el || !editor) return;
    let timer = null;

    const update = () => {
        timer = null;
        const model = editor.getModel();
        if (!model) {
            el.textContent = '';
            return;
        }
        const selection = editor.getSelection();
        if (selection && !selection.isEmpty()) {
            el.textContent = formatCount(countWords(model.getValueInRange(selection)), true);
        } else {
            el.textContent = formatCount(countWords(model.getValue()));
        }
    };
    const schedule = () => {
        if (timer) clearTimeout(timer);
        timer = setTimeout(update, DEBOUNCE_MS);
    };

    editor.onDidChangeModelContent(schedule);
    editor.onDidChangeCursorSelection(schedule);
    editor.onDidChangeModel(update);
    update();
}
