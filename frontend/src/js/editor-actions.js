/**
 * editor-actions.js
 *  Monaco editor actions whose label follows the UI language. Monaco keeps
 *  the label an action was added with (command palette F1, context menu), so
 *  every action added here is added again, under the same id and with the
 *  same keys, when the language changes.
 */

import { t, onLangChange } from '../i18n/index.js';

/** @type {Array<{editor: any, labelKey: string, descriptor: object, disposable: any}>} */
const _actions = [];
let _subscribed = false;

function register(entry) {
    entry.disposable?.dispose();
    entry.disposable = entry.editor.addAction({ ...entry.descriptor, label: t(entry.labelKey) });
}

function relabelAll() {
    for (const entry of _actions) register(entry);
}

/**
 * `editor.addAction` with the label given as a translation key.
 * @param {import('monaco-editor').editor.IStandaloneCodeEditor} editor
 * @param {{labelKey: string} & Omit<import('monaco-editor').editor.IActionDescriptor, 'label'>} action
 */
export function addTranslatedAction(editor, { labelKey, ...descriptor }) {
    if (!_subscribed) {
        _subscribed = true;
        onLangChange(relabelAll);
    }
    const entry = { editor, labelKey, descriptor, disposable: null };
    register(entry);
    _actions.push(entry);
    return entry;
}
