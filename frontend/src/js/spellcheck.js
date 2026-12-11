/**
 * spellcheck.js
 *  Spell checking of the text in the editor (backend `spell_check`): unknown
 *  words of the prose are underlined. Code, math, raw text, labels, links and
 *  comments are not checked (the backend reads Typst's syntax tree).
 *
 *  The quick fix list (Ctrl+. or right-click > Spelling suggestions) offers
 *  the corrections and "Add to dictionary". The checker can be turned off and
 *  its language chosen in the View menu (remembered).
 */

import * as monaco from 'monaco-editor';
import { t, getLang } from '../i18n/index.js';
import { addTranslatedAction } from './editor-actions.js';

/** Backend call, looked up at call time (`withGlobalTauri`). */
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

export const LANGS = ['fr', 'en'];
const OWNER = 'spell';
const DEBOUNCE_MS = 500;
const ADD_COMMAND = 'typst.spell.addWord';
const ENABLED_KEY = 'spellcheck-enabled';
const LANG_KEY = 'spellcheck-lang';

let _editor = null;

/** Loads the dictionary of `lang` in the background (errors are not shown). */
function preload(lang) {
    Promise.resolve()
        .then(() => invoke('spell_preload', { lang }))
        .catch(() => {});
}
let _timer = null;
let _onChange = [];

/** Whether the checker is on (default: on). */
export function isSpellcheckEnabled() {
    try {
        return localStorage.getItem(ENABLED_KEY) !== '0';
    } catch {
        return true;
    }
}

/** Dictionary language: the one chosen, else the UI language, else French. */
export function getSpellLang() {
    let lang = null;
    try {
        lang = localStorage.getItem(LANG_KEY);
    } catch { /* default */ }
    if (LANGS.includes(lang)) return lang;
    const ui = getLang?.();
    return LANGS.includes(ui) ? ui : 'fr';
}

/** Registers `fn()`, called when the checker is turned on/off or changes language. */
export function onSpellSettingsChange(fn) {
    _onChange.push(fn);
}

function settingsChanged() {
    for (const fn of _onChange) fn();
    recheck();
}

export function setSpellcheckEnabled(on) {
    try { localStorage.setItem(ENABLED_KEY, on ? '1' : '0'); } catch { /* not kept */ }
    settingsChanged();
}

export function setSpellLang(lang) {
    if (!LANGS.includes(lang)) return;
    try { localStorage.setItem(LANG_KEY, lang); } catch { /* not kept */ }
    preload(lang);
    settingsChanged();
}

/** Monaco markers of the unknown words. */
export function toMarkers(misspellings) {
    return misspellings.map(m => ({
        severity: monaco.MarkerSeverity.Info,
        message: t('spell.unknown', { word: m.word }),
        source: t('spell.source'),
        startLineNumber: m.line,
        startColumn: m.column,
        endLineNumber: m.line,
        endColumn: m.column + m.length,
        code: m.word,
    }));
}

/** The spell markers of `model` that cover `position`. */
export function markerAt(model, position) {
    return monaco.editor.getModelMarkers({ owner: OWNER, resource: model.uri })
        .find(m => m.startLineNumber === position.lineNumber
            && m.startColumn <= position.column && position.column <= m.endColumn) ?? null;
}

/** Checks the model in the editor now (or clears its marks when off). */
export async function recheck() {
    clearTimeout(_timer);
    const model = _editor?.getModel();
    if (!model) return;
    if (!isSpellcheckEnabled() || model.getLanguageId() !== 'typst') {
        monaco.editor.setModelMarkers(model, OWNER, []);
        return;
    }
    const version = model.getVersionId();
    const lang = getSpellLang();
    let found;
    try {
        found = await invoke('spell_check', { lang, text: model.getValue() });
    } catch (e) {
        console.warn('[spell] check failed', e);
        return;
    }
    // Typed meanwhile: the next check comes with the debounce.
    if (model.isDisposed() || model.getVersionId() !== version || getSpellLang() !== lang) return;
    const list = Array.isArray(found) && isSpellcheckEnabled() ? toMarkers(found) : [];
    monaco.editor.setModelMarkers(model, OWNER, list);
}

function schedule() {
    clearTimeout(_timer);
    _timer = setTimeout(recheck, DEBOUNCE_MS);
}

/** Adds `word` to the personal dictionary and checks again. */
export async function addWord(word) {
    try {
        await invoke('spell_add_word', { word });
    } catch (e) {
        console.warn('[spell] add failed', e);
        return;
    }
    await recheck();
}

/**
 * Quick fixes of the spell markers in `context`: the corrections, then
 * "Add to dictionary".
 */
export async function codeActions(model, context) {
    const actions = [];
    for (const marker of context.markers.filter(m => m.owner === OWNER)) {
        const word = model.getValueInRange(marker);
        let suggestions = [];
        try {
            suggestions = await invoke('spell_suggest', { lang: getSpellLang(), word });
        } catch { /* only "add" */ }
        suggestions.forEach((text, i) => actions.push({
            title: text,
            kind: 'quickfix',
            diagnostics: [marker],
            isPreferred: i === 0,
            edit: {
                edits: [{
                    resource: model.uri,
                    versionId: model.getVersionId(),
                    textEdit: { range: marker, text },
                }],
            },
        }));
        actions.push({
            title: t('spell.add', { word }),
            kind: 'quickfix',
            diagnostics: [marker],
            command: { id: ADD_COMMAND, title: t('spell.add', { word }), arguments: [word] },
        });
    }
    return { actions, dispose() {} };
}

/**
 * Starts checking the editor: on edits (debounced), on file switches and
 * when the settings change.
 * @param {import('monaco-editor').editor.IStandaloneCodeEditor} editor
 */
export function initSpellcheck(editor) {
    _editor = editor;
    editor.onDidChangeModelContent(schedule);
    editor.onDidChangeModel(() => recheck());

    monaco.editor.registerCommand(ADD_COMMAND, (_accessor, word) => addWord(word));
    monaco.languages.registerCodeActionProvider('typst', {
        provideCodeActions: (model, _range, context) => codeActions(model, context),
    }, { providedCodeActionKinds: ['quickfix'] });

    // Right-click on an unknown word: its suggestions.
    const onWord = editor.createContextKey('typstSpellWord', false);
    editor.onDidChangeCursorPosition(({ position }) => {
        const model = editor.getModel();
        onWord.set(!!model && !!markerAt(model, position));
    });
    addTranslatedAction(editor, {
        id: 'typst-spell-fix',
        labelKey: 'spell.menu_suggestions',
        precondition: 'typstSpellWord',
        contextMenuGroupId: '0_spell',
        contextMenuOrder: 0,
        run: (ed) => ed.getAction('editor.action.quickFix')?.run(),
    });

    if (isSpellcheckEnabled()) preload(getSpellLang());
    recheck();
}
