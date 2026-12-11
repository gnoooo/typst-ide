import { describe, it, expect, vi } from 'vitest';

let lang = 'en';
const listeners = [];
vi.mock('../src/i18n/index.js', () => ({
    t: (k) => `${lang}:${k}`,
    onLangChange: (fn) => listeners.push(fn),
}));

const { addTranslatedAction } = await import('../src/js/editor-actions.js');

function fakeEditor() {
    const actions = new Map();
    return {
        actions,
        addAction(desc) {
            if (actions.has(desc.id)) throw new Error(`duplicate ${desc.id}`);
            actions.set(desc.id, desc);
            return { dispose: () => actions.delete(desc.id) };
        },
    };
}

describe('addTranslatedAction', () => {
    it('adds the action with its translated label and relabels it on a language change', () => {
        const editor = fakeEditor();
        const run = vi.fn();
        addTranslatedAction(editor, { id: 'bold', labelKey: 'shortcut.bold', keybindings: [1], run });
        expect(editor.actions.get('bold')).toMatchObject({ label: 'en:shortcut.bold', keybindings: [1] });
        lang = 'fr';
        listeners.forEach(fn => fn('fr'));
        expect(editor.actions.size).toBe(1);
        expect(editor.actions.get('bold')).toMatchObject({ label: 'fr:shortcut.bold', keybindings: [1] });
        editor.actions.get('bold').run();
        expect(run).toHaveBeenCalled();
        expect(listeners).toHaveLength(1);
    });
});
