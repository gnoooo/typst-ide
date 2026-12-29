import { describe, it, expect, vi, beforeEach } from 'vitest';

class Range {
    constructor(a, b, c, d) { Object.assign(this, { startLineNumber: a, startColumn: b, endLineNumber: c, endColumn: d }); }
}
const providers = {};
const keybindings = [];
vi.mock('monaco-editor', () => ({
    Range,
    KeyMod: { Shift: 1024, Alt: 512 },
    KeyCode: { KeyF: 36 },
    languages: {
        CompletionItemKind: { Function: 1, Class: 2, Property: 3, Constant: 4, File: 5, Module: 6, Reference: 7, Text: 8, Operator: 9, Snippet: 10 },
        CompletionItemInsertTextRule: { InsertAsSnippet: 4 },
        CompletionTriggerKind: { Invoke: 0, TriggerCharacter: 1, TriggerForIncompleteCompletions: 2 },
        registerCompletionItemProvider: (_lang, p) => { providers.complete = p; },
        registerHoverProvider: (_lang, p) => { providers.hover = p; },
        registerDefinitionProvider: (_lang, p) => { providers.definition = p; },
        registerDocumentFormattingEditProvider: (_lang, p) => { providers.format = p; },
    },
    editor: {
        registerEditorOpener: (o) => { providers.opener = o; },
        onDidCreateEditor: (fn) => { providers.onCreate = fn; },
        addKeybindingRule: (rule) => { keybindings.push(rule); },
    },
}));
const invoke = vi.fn();
globalThis.window = { __TAURI__: { core: { invoke: (...a) => invoke(...a) } } };

const { toSuggestions, toHover, toLocation, startOf, monacoKind, registerTypstAssist } = await import('../src/js/typst-assist.js');

describe('toSuggestions', () => {
    it('maps items to snippet suggestions over the replaced range, in Typst order', () => {
        const result = {
            line: 1, column: 2,
            items: [
                { label: 'text', kind: 'func', insert: 'text(${1})', detail: 'Customizes text.' },
                { label: 'table', kind: 'func', insert: 'table', detail: null },
            ],
        };
        const { suggestions } = toSuggestions(result, { lineNumber: 1, column: 5 });
        expect(suggestions).toHaveLength(2);
        expect(suggestions[0]).toMatchObject({
            label: 'text', kind: 1, insertText: 'text(${1})', insertTextRules: 4,
            documentation: { value: 'Customizes text.' }, sortText: '00000',
        });
        expect(suggestions[0].range).toMatchObject({ startLineNumber: 1, startColumn: 2, endColumn: 5 });
        expect(suggestions[1].documentation).toBeUndefined();
        expect(suggestions[1].sortText).toBe('00001');
        expect(toSuggestions(result, { lineNumber: 1, column: 5 }).incomplete).toBe(false);
    });

    it('passes on that a long list is incomplete', () => {
        const result = { line: 1, column: 9, items: [], incomplete: true };
        expect(toSuggestions(result, { lineNumber: 1, column: 11 }).incomplete).toBe(true);
    });

    it('returns an empty list without a result', () => {
        expect(toSuggestions(null, { lineNumber: 1, column: 1 })).toEqual({ suggestions: [] });
    });

    it('falls back to a text kind', () => {
        expect(monacoKind('unknown')).toBe(8);
        expect(monacoKind('label')).toBe(7);
    });
});

describe('toHover', () => {
    it('fences code tooltips and keeps text ones', () => {
        expect(toHover({ kind: 'code', value: '1pt' }).contents[0].value).toBe('```typst\n1pt\n```');
        expect(toHover({ kind: 'text', value: 'Docs' }).contents[0].value).toBe('Docs');
        expect(toHover(null)).toBeNull();
    });
});

describe('toLocation and startOf', () => {
    it('maps a definition to its range in the given model', () => {
        const target = { path: 'utils.typ', line: 2, column: 6, end_line: 2, end_column: 12 };
        expect(toLocation(target, 'uri:utils')).toEqual({
            uri: 'uri:utils',
            range: new Range(2, 6, 2, 12),
        });
        expect(toLocation(null, 'uri:utils')).toBeNull();
        expect(toLocation(target, null)).toBeNull();
    });

    it('takes the start of a range or a position', () => {
        expect(startOf(new Range(3, 4, 5, 6))).toEqual({ lineNumber: 3, column: 4 });
        expect(startOf({ lineNumber: 7, column: 2 })).toEqual({ lineNumber: 7, column: 2 });
        expect(startOf(undefined)).toEqual({ lineNumber: 1, column: 1 });
    });
});

describe('registerTypstAssist', () => {
    const model = {
        v: 1, uri: 'uri:main.typ', text: 'x',
        getVersionId() { return this.v; },
        getValue() { return this.text; },
        getFullModelRange: () => 'full',
    };
    const openAt = vi.fn(async () => true);
    const onFormatError = vi.fn();
    let trigger;
    registerTypstAssist({
        editor: { getContribution: () => ({ model: { onDidTrigger: (fn) => { trigger = fn; } } }) },
        getSources: () => ({ source: 'x', mainPath: null, active: null }),
        getModel: () => model,
        uriOf: (path) => `uri:${path}`,
        openAt,
        onFormatError,
    });

    beforeEach(() => { invoke.mockReset(); onFormatError.mockReset(); model.v = 1; model.text = 'x'; });

    it('sends the sources, the cursor and whether the user asked', async () => {
        invoke.mockResolvedValue({ line: 1, column: 1, items: [] });
        trigger({ auto: false });
        await providers.complete.provideCompletionItems(model, { lineNumber: 2, column: 3 }, { triggerKind: 0 });
        expect(invoke).toHaveBeenCalledWith('complete', {
            source: 'x', mainPath: null, active: null,
            cursor: { lineNumber: 2, column: 3 }, explicit: true, wait: true,
        });
    });

    it('is not explicit while typing, although Monaco says Invoke', async () => {
        invoke.mockResolvedValue({ line: 1, column: 1, items: [] });
        trigger({ auto: true });
        await providers.complete.provideCompletionItems(model, { lineNumber: 1, column: 4 }, { triggerKind: 0 });
        expect(invoke.mock.calls[0][1]).toMatchObject({ explicit: false, wait: true });
    });

    it('waits for the compile when an incomplete list asks again', async () => {
        invoke.mockResolvedValue({ line: 1, column: 1, items: [] });
        await providers.complete.provideCompletionItems(model, { lineNumber: 1, column: 4 }, { triggerKind: 2 });
        expect(invoke.mock.calls[0][1].wait).toBe(true);
        await providers.complete.provideCompletionItems(model, { lineNumber: 1, column: 4 }, { triggerKind: 1 });
        expect(invoke.mock.calls[1][1].wait).toBe(false);
    });

    it('drops results made stale by an edit and ignores other models', async () => {
        invoke.mockImplementation(async () => { model.v = 2; return { line: 1, column: 1, items: [{ label: 'a', kind: 'func', insert: 'a', detail: null }] }; });
        const r = await providers.complete.provideCompletionItems(model, { lineNumber: 1, column: 1 }, { triggerKind: 1 });
        expect(r.suggestions).toEqual([]);
        const other = { getVersionId: () => 1 };
        expect(await providers.hover.provideHover(other, { lineNumber: 1, column: 1 })).toBeNull();
        expect(invoke).toHaveBeenCalledTimes(1);
    });

    it('finds definitions in the model of their file', async () => {
        invoke.mockResolvedValue({ path: 'utils.typ', line: 2, column: 6, end_line: 2, end_column: 12 });
        const location = await providers.definition.provideDefinition(model, { lineNumber: 1, column: 3 });
        expect(invoke).toHaveBeenCalledWith('definition', {
            source: 'x', mainPath: null, active: null, cursor: { lineNumber: 1, column: 3 },
        });
        expect(location).toEqual({ uri: 'uri:utils.typ', range: new Range(2, 6, 2, 12) });

        invoke.mockResolvedValue(null);
        expect(await providers.definition.provideDefinition(model, { lineNumber: 1, column: 1 })).toBeNull();
    });

    it('opens another file through the workspace, and leaves the same file to Monaco', async () => {
        const editor = { getModel: () => model };
        expect(providers.opener.openCodeEditor(editor, 'uri:main.typ', new Range(4, 2, 4, 9))).toBe(false);
        expect(openAt).not.toHaveBeenCalled();

        expect(await providers.opener.openCodeEditor(editor, 'uri:utils.typ', new Range(2, 6, 2, 12))).toBe(true);
        expect(openAt).toHaveBeenCalledWith('uri:utils.typ', { lineNumber: 2, column: 6 });
    });

    it('makes the peek view read-only, and only it', async () => {
        const peek = { getParentEditor: () => ({}), updateOptions: vi.fn() };
        const main = { updateOptions: vi.fn() };
        providers.onCreate(peek);
        providers.onCreate(main);
        await Promise.resolve();
        expect(peek.updateOptions).toHaveBeenCalledWith({ readOnly: true });
        expect(main.updateOptions).not.toHaveBeenCalled();
    });

    it('formats the whole document with the editor indentation', async () => {
        model.text = '#let  x=1';
        invoke.mockResolvedValue('#let x = 1\n');
        const edits = await providers.format.provideDocumentFormattingEdits(model, { tabSize: 4, insertSpaces: true });
        expect(invoke).toHaveBeenCalledWith('format_document', { source: '#let  x=1', tabSize: 4 });
        expect(edits).toEqual([{ range: 'full', text: '#let x = 1\n' }]);
    });

    it('changes nothing when already formatted, or typed in meanwhile', async () => {
        invoke.mockResolvedValue('x');
        expect(await providers.format.provideDocumentFormattingEdits(model, { tabSize: 2 })).toEqual([]);

        invoke.mockImplementation(async () => { model.v = 2; return 'y'; });
        expect(await providers.format.provideDocumentFormattingEdits(model, { tabSize: 2 })).toEqual([]);
    });

    it('says why a document with syntax errors is not formatted', async () => {
        invoke.mockRejectedValue('backend.format.syntax_error');
        expect(await providers.format.provideDocumentFormattingEdits(model, { tabSize: 2 })).toEqual([]);
        expect(onFormatError).toHaveBeenCalledWith('backend.format.syntax_error');
    });

    it('does not format other models (diff views)', async () => {
        const other = { ...model };
        expect(await providers.format.provideDocumentFormattingEdits(other, { tabSize: 2 })).toEqual([]);
        expect(invoke).not.toHaveBeenCalled();
    });

    it('binds Shift+Alt+F to Format Document on every system', () => {
        expect(keybindings).toEqual([{
            keybinding: 1024 | 512 | 36,
            command: 'editor.action.formatDocument',
            when: 'editorTextFocus && !editorReadonly',
        }]);
    });
});
