/**
 * typst-assist.js
 *  Autocompletion, hover tooltips and go to definition from the Typst
 *  compiler (`typst-ide`, backend commands `complete`, `hover` and
 *  `definition`): functions and their parameters, fields and methods,
 *  symbols, fonts, project paths, packages and the labels of the document,
 *  with their documentation, and where a name, a label or an included file
 *  is defined. Format Document runs typstyle (backend `format_document`).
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
 * Monaco completion list of a backend result. An `incomplete` list (more
 * matches than the backend sends, such as the packages of Typst Universe) is
 * asked for again as the user types, instead of being filtered by Monaco.
 * @param {{line: number, column: number, items: Array<{label: string, kind: string, insert: string, detail: string|null}>, incomplete?: boolean}|null} result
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
    return { suggestions, incomplete: !!result.incomplete };
}

/** Monaco hover contents of a backend tooltip. */
export function toHover(tooltip) {
    if (!tooltip?.value) return null;
    const value = tooltip.kind === 'code'
        ? '```typst\n' + tooltip.value + '\n```'
        : tooltip.value;
    return { contents: [{ value }] };
}

/**
 * Monaco location of a backend definition, in the model `uri` of its file.
 * @param {{path: string, line: number, column: number, end_line: number, end_column: number}|null} target
 * @param {import('monaco-editor').Uri} uri
 */
export function toLocation(target, uri) {
    if (!target?.path || !uri) return null;
    return {
        uri,
        range: new monaco.Range(target.line, target.column, target.end_line, target.end_column),
    };
}

/** Start of a Monaco range or position (`{ lineNumber, column }`). */
export function startOf(selectionOrPosition) {
    if (!selectionOrPosition) return { lineNumber: 1, column: 1 };
    if ('startLineNumber' in selectionOrPosition) {
        return { lineNumber: selectionOrPosition.startLineNumber, column: selectionOrPosition.startColumn };
    }
    return { lineNumber: selectionOrPosition.lineNumber, column: selectionOrPosition.column };
}

let _registered = false;

/**
 * Registers the providers for the `typst` language (once).
 * @param {object} opts
 * @param {import('monaco-editor').editor.ICodeEditor} opts.editor The main editor
 * @param {() => object} opts.getSources Compile sources (`getCompileSources`)
 * @param {() => import('monaco-editor').editor.ITextModel|null} opts.getModel
 *   Model of the file in the editor: other models (diff views) get nothing.
 * @param {(path: string) => import('monaco-editor').Uri} opts.uriOf
 *   Model URI of a project file (`fileUri`), for definitions.
 * @param {(uri: import('monaco-editor').Uri, position: {lineNumber: number, column: number}) => Promise<boolean>} opts.openAt
 *   Shows another project file at a position, for definitions in it.
 * @param {(message: string) => void} [opts.onFormatError]
 *   Says why the document was not formatted (syntax errors).
 */
export function registerTypstAssist({ editor, getSources, getModel, uriOf, openAt, onFormatError }) {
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

    // Monaco reports `Invoke` both for Ctrl+Space and for the list it opens
    // by itself while a word is typed. Only its internal trigger event, sent
    // right before the provider is called, tells them apart.
    let requested = false;
    editor.getContribution('editor.contrib.suggestController')?.model
        ?.onDidTrigger(({ auto }) => { requested = !auto; });

    monaco.languages.registerCompletionItemProvider('typst', {
        triggerCharacters: TRIGGER_CHARACTERS,
        provideCompletionItems: async (model, position, context) => {
            const result = await request('complete', model, position, {
                // Typst then proposes something everywhere, plain text included.
                explicit: requested,
                // A word being typed, or a list already open that asks to be
                // completed, waits for a running compile instead of closing empty.
                wait: context.triggerKind !== monaco.languages.CompletionTriggerKind.TriggerCharacter,
            });
            return toSuggestions(result, position);
        },
    });

    monaco.languages.registerHoverProvider('typst', {
        provideHover: async (model, position) => toHover(await request('hover', model, position)),
    });

    // F12, Ctrl+click and the context menu.
    monaco.languages.registerDefinitionProvider('typst', {
        provideDefinition: async (model, position) => {
            const target = await request('definition', model, position);
            return toLocation(target, target?.path ? uriOf(target.path) : null);
        },
    });

    // A definition in another project file: Monaco shows only the model of
    // its editor, the workspace opens the file and moves the cursor there.
    // In the same file, Monaco jumps on its own.
    monaco.editor.registerEditorOpener({
        openCodeEditor: (editor, resource, selectionOrPosition) => {
            if (String(resource) === String(editor.getModel()?.uri)) return false;
            return openAt(resource, startOf(selectionOrPosition));
        },
    });

    // Format Document (Shift+Alt+F, Edit menu, right-click): typstyle, with
    // the indentation of the editor. One edit over the whole text: Monaco
    // keeps the cursor near where it was, and Ctrl+Z undoes it at once.
    monaco.languages.registerDocumentFormattingEditProvider('typst', {
        provideDocumentFormattingEdits: async (model, options) => {
            if (model !== getModel()) return [];
            const version = model.getVersionId();
            const source = model.getValue();
            try {
                const text = await invoke('format_document', { source, tabSize: options.tabSize });
                // Typed while it was formatted: the result is for an older text.
                if (model.getVersionId() !== version || text === source) return [];
                return [{ range: model.getFullModelRange(), text }];
            } catch (err) {
                onFormatError?.(String(err));
                return [];
            }
        },
    });
    // Monaco binds it to Ctrl+Shift+I on Linux only: Shift+Alt+F, the one
    // of the menu, works on every system.
    monaco.editor.addKeybindingRule({
        keybinding: monaco.KeyMod.Shift | monaco.KeyMod.Alt | monaco.KeyCode.KeyF,
        command: 'editor.action.formatDocument',
        when: 'editorTextFocus && !editorReadonly',
    });

    // The peek view (Alt+F12) shows the file of a definition in a small
    // embedded editor. The autosave follows the main editor only, so text
    // typed in there could be lost: it is read-only. Embedded editors are
    // fully built once their constructor returns, hence the microtask.
    monaco.editor.onDidCreateEditor((editor) => {
        queueMicrotask(() => {
            if (typeof editor.getParentEditor === 'function') editor.updateOptions({ readOnly: true });
        });
    });
}
