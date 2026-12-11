/**
 * typst-assist.js
 *  Autocompletion and hover tooltips from the Typst compiler (`typst-ide`,
 *  backend commands `complete` and `hover`): functions and their parameters,
 *  fields and methods, symbols, fonts, project paths, packages and the labels
 *  of the document, with their documentation.
 *
 *  Requests carry the editor sources, like a compile, so they work on unsaved
 *  text and see the whole project.
 */

import * as monaco from 'monaco-editor';

/** Backend call, looked up at call time (`withGlobalTauri`). */
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

/** Characters after which Typst has something to complete. */
export const TRIGGER_CHARACTERS = ['#', '.', '@', '<', '(', ',', ':', '"', '/', '$'];

/** Monaco kind of a `typst-ide` completion kind. */
export function monacoKind(kind) {
    const K = monaco.languages.CompletionItemKind;
    switch (kind) {
        case 'func': return K.Function;
        case 'type': return K.Class;
        case 'param': return K.Property;
        case 'constant': return K.Constant;
        case 'path': return K.File;
        case 'package': return K.Module;
        case 'label': return K.Reference;
        case 'font': return K.Text;
        case 'symbol': return K.Operator;
        case 'syntax': return K.Snippet;
        default: return K.Text;
    }
}

/**
 * Monaco completion list of a backend result.
 * @param {{line: number, column: number, items: Array<{label: string, kind: string, insert: string, detail: string|null}>}|null} result
 * @param {import('monaco-editor').Position} position
 */
export function toSuggestions(result, position) {
    if (!result) return { suggestions: [] };
    const range = new monaco.Range(result.line, result.column, position.lineNumber, position.column);
    const suggestions = result.items.map((item, index) => ({
        label: item.label,
        kind: monacoKind(item.kind),
        insertText: item.insert,
        insertTextRules: monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet,
        documentation: item.detail ? { value: item.detail } : undefined,
        range,
        // Keep Typst's order (best first) among equally good matches.
        sortText: String(index).padStart(5, '0'),
    }));
    return { suggestions };
}

/** Monaco hover contents of a backend tooltip. */
export function toHover(tooltip) {
    if (!tooltip?.value) return null;
    const value = tooltip.kind === 'code'
        ? '```typst\n' + tooltip.value + '\n```'
        : tooltip.value;
    return { contents: [{ value }] };
}

let _registered = false;

/**
 * Registers the providers for the `typst` language (once).
 * @param {object} opts
 * @param {() => object} opts.getSources Compile sources (`getCompileSources`)
 * @param {() => import('monaco-editor').editor.ITextModel|null} opts.getModel
 *   Model of the file in the editor: other models (diff views) get nothing.
 */
export function registerTypstAssist({ getSources, getModel }) {
    if (_registered) return;
    _registered = true;

    const request = async (command, model, position, extra = {}) => {
        if (model !== getModel()) return null;
        const version = model.getVersionId();
        try {
            const result = await invoke(command, {
                ...getSources(),
                cursor: { lineNumber: position.lineNumber, column: position.column },
                ...extra,
            });
            // Typed further while the backend worked: Monaco asks again.
            return model.getVersionId() === version ? result : null;
        } catch (e) {
            console.warn(`[assist] ${command} failed`, e);
            return null;
        }
    };

    monaco.languages.registerCompletionItemProvider('typst', {
        triggerCharacters: TRIGGER_CHARACTERS,
        provideCompletionItems: async (model, position, context) => {
            const explicit = context.triggerKind === monaco.languages.CompletionTriggerKind.Invoke;
            const result = await request('complete', model, position, { explicit });
            return toSuggestions(result, position);
        },
    });

    monaco.languages.registerHoverProvider('typst', {
        provideHover: async (model, position) => toHover(await request('hover', model, position)),
    });
}
