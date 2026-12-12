import { describe, it, expect, vi, beforeEach } from 'vitest';

class Range {
    constructor(a, b, c, d) { Object.assign(this, { startLineNumber: a, startColumn: b, endLineNumber: c, endColumn: d }); }
}
const providers = {};
vi.mock('monaco-editor', () => ({
    Range,
    languages: {
        CompletionItemKind: { Function: 1, Class: 2, Property: 3, Constant: 4, File: 5, Module: 6, Reference: 7, Text: 8, Operator: 9, Snippet: 10 },
        CompletionItemInsertTextRule: { InsertAsSnippet: 4 },
        CompletionTriggerKind: { Invoke: 0, TriggerCharacter: 1, TriggerForIncompleteCompletions: 2 },
        registerCompletionItemProvider: (_lang, p) => { providers.complete = p; },
        registerHoverProvider: (_lang, p) => { providers.hover = p; },
    },
}));
const invoke = vi.fn();
globalThis.window = { __TAURI__: { core: { invoke: (...a) => invoke(...a) } } };

const { toSuggestions, toHover, monacoKind, registerTypstAssist } = await import('../src/js/typst-assist.js');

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

describe('registerTypstAssist', () => {
    const model = { v: 1, getVersionId() { return this.v; } };
    registerTypstAssist({ getSources: () => ({ source: 'x', mainPath: null, active: null }), getModel: () => model });

    beforeEach(() => { invoke.mockReset(); model.v = 1; });

    it('sends the sources, the cursor and whether the request was explicit', async () => {
        invoke.mockResolvedValue({ line: 1, column: 1, items: [] });
        await providers.complete.provideCompletionItems(model, { lineNumber: 2, column: 3 }, { triggerKind: 0 });
        expect(invoke).toHaveBeenCalledWith('complete', {
            source: 'x', mainPath: null, active: null,
            cursor: { lineNumber: 2, column: 3 }, explicit: true,
        });
    });

    it('waits for the compile when an incomplete list asks again', async () => {
        invoke.mockResolvedValue({ line: 1, column: 1, items: [] });
        await providers.complete.provideCompletionItems(model, { lineNumber: 1, column: 4 }, { triggerKind: 2 });
        expect(invoke.mock.calls[0][1].explicit).toBe(true);
        await providers.complete.provideCompletionItems(model, { lineNumber: 1, column: 4 }, { triggerKind: 1 });
        expect(invoke.mock.calls[1][1].explicit).toBe(false);
    });

    it('drops results made stale by an edit and ignores other models', async () => {
        invoke.mockImplementation(async () => { model.v = 2; return { line: 1, column: 1, items: [{ label: 'a', kind: 'func', insert: 'a', detail: null }] }; });
        const r = await providers.complete.provideCompletionItems(model, { lineNumber: 1, column: 1 }, { triggerKind: 1 });
        expect(r.suggestions).toEqual([]);
        const other = { getVersionId: () => 1 };
        expect(await providers.hover.provideHover(other, { lineNumber: 1, column: 1 })).toBeNull();
        expect(invoke).toHaveBeenCalledTimes(1);
    });
});
