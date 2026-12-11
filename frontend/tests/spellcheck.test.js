import { describe, it, expect, vi, beforeEach } from 'vitest';

const markers = new Map();
const registered = {};
vi.mock('monaco-editor', () => ({
    MarkerSeverity: { Info: 2 },
    editor: {
        setModelMarkers: (model, owner, list) => markers.set(`${owner}:${model.uri}`, list.map(m => ({ ...m, owner }))),
        getModelMarkers: ({ owner, resource }) => markers.get(`${owner}:${resource}`) ?? [],
        registerCommand: (id, fn) => { registered[id] = fn; },
    },
    languages: {
        registerCodeActionProvider: (_lang, provider) => { registered.codeActions = provider; },
    },
}));
let uiLang = 'en';
vi.mock('../src/i18n/index.js', () => ({
    t: (k, p) => (p ? `${k}:${JSON.stringify(p)}` : k),
    getLang: () => uiLang,
    onLangChange: () => {},
}));
const storage = new Map();
globalThis.localStorage = {
    getItem: (k) => storage.get(k) ?? null,
    setItem: (k, v) => storage.set(k, String(v)),
};
const invoke = vi.fn();
globalThis.window = { __TAURI__: { core: { invoke: (...a) => invoke(...a) } } };

const spell = await import('../src/js/spellcheck.js');

function fakeModel(text) {
    return {
        uri: 'file:///main.typ', text, version: 1, disposed: false,
        getValue() { return this.text; },
        getVersionId() { return this.version; },
        getLanguageId: () => 'typst',
        isDisposed() { return this.disposed; },
        getValueInRange(r) { return this.text.split('\n')[r.startLineNumber - 1].slice(r.startColumn - 1, r.endColumn - 1); },
    };
}
function fakeEditor(model) {
    const listeners = { content: [], model: [], cursor: [] };
    return {
        model,
        getModel() { return this.model; },
        onDidChangeModelContent: (fn) => listeners.content.push(fn),
        onDidChangeModel: (fn) => listeners.model.push(fn),
        onDidChangeCursorPosition: (fn) => listeners.cursor.push(fn),
        createContextKey: (_k, v) => ({ value: v, set(x) { this.value = x; } }),
        addAction: () => ({ dispose() {} }),
        getAction: () => null,
        listeners,
    };
}
const flush = () => new Promise(r => setTimeout(r, 0));

describe('settings', () => {
    beforeEach(() => storage.clear());
    it('is on by default and follows the UI language until one is chosen', () => {
        expect(spell.isSpellcheckEnabled()).toBe(true);
        uiLang = 'de';
        expect(spell.getSpellLang()).toBe('fr');
        uiLang = 'en';
        expect(spell.getSpellLang()).toBe('en');
        invoke.mockResolvedValue([]);
        spell.setSpellLang('fr');
        expect(spell.getSpellLang()).toBe('fr');
        spell.setSpellLang('xx');
        expect(spell.getSpellLang()).toBe('fr');
    });
});

describe('checking the editor', () => {
    const model = fakeModel('Un mott ici\nencore');
    const editor = fakeEditor(model);
    spell.initSpellcheck(editor);
    const key = `spell:${model.uri}`;

    beforeEach(() => { storage.clear(); storage.set('spellcheck-lang', 'fr'); invoke.mockReset(); model.version = 1; });

    it('underlines the unknown words with their position', async () => {
        invoke.mockImplementation(async (cmd) => (cmd === 'spell_check' ? [{ line: 1, column: 4, length: 4, word: 'mott' }] : undefined));
        await spell.recheck();
        expect(invoke).toHaveBeenCalledWith('spell_check', { lang: 'fr', text: 'Un mott ici\nencore' });
        expect(markers.get(key)).toMatchObject([{ startLineNumber: 1, startColumn: 4, endColumn: 8, severity: 2, code: 'mott' }]);
        expect(spell.markerAt(model, { lineNumber: 1, column: 6 })).not.toBeNull();
        expect(spell.markerAt(model, { lineNumber: 1, column: 10 })).toBeNull();
    });

    it('drops a result the text moved past, and clears the marks when off', async () => {
        invoke.mockImplementation(async () => { model.version = 2; return [{ line: 1, column: 1, length: 2, word: 'Un' }]; });
        markers.set(key, []);
        await spell.recheck();
        expect(markers.get(key)).toEqual([]);
        markers.set(key, [{ owner: 'spell' }]);
        spell.setSpellcheckEnabled(false);
        await flush();
        expect(markers.get(key)).toEqual([]);
    });

    it('offers the corrections, then adding the word, which checks again', async () => {
        invoke.mockImplementation(async (cmd) => {
            if (cmd === 'spell_suggest') return ['mot', 'motte'];
            if (cmd === 'spell_check') return [];
            return undefined;
        });
        const marker = { owner: 'spell', startLineNumber: 1, startColumn: 4, endLineNumber: 1, endColumn: 8 };
        const { actions } = await registered.codeActions.provideCodeActions(model, marker, { markers: [marker, { owner: 'typst' }] });
        expect(actions.map(a => a.title)).toEqual(['mot', 'motte', 'spell.add:{"word":"mott"}']);
        expect(actions[0]).toMatchObject({ isPreferred: true, edit: { edits: [{ textEdit: { text: 'mot', range: marker } }] } });
        expect(actions[2].command).toMatchObject({ id: 'typst.spell.addWord', arguments: ['mott'] });
        await registered['typst.spell.addWord'](null, 'mott');
        expect(invoke).toHaveBeenCalledWith('spell_add_word', { word: 'mott' });
        expect(invoke).toHaveBeenLastCalledWith('spell_check', expect.anything());
    });
});
