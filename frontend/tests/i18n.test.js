import { describe, it, expect, beforeEach } from 'vitest';
import { t, setLang, getLang, initI18n } from '../src/i18n/index.js';
import fr from '../src/i18n/fr.json';
import en from '../src/i18n/en.json';

// Stubs minimaux : setLang() touche localStorage et document.
globalThis.localStorage = {
    store: new Map(),
    getItem(k) { return this.store.get(k) ?? null; },
    setItem(k, v) { this.store.set(k, String(v)); },
    removeItem(k) { this.store.delete(k); },
};
globalThis.document = {
    documentElement: { lang: '' },
    querySelectorAll: () => [],
};

describe('i18n', () => {
    beforeEach(() => {
        setLang('fr');
    });

    it('returns the key when it is unknown', () => {
        expect(t('this.key.does.not.exist')).toBe('this.key.does.not.exist');
    });

    it('returns a known key in the current language', () => {
        setLang('fr');
        expect(t('menu.file')).toBe(fr['menu.file']);
    });

    it('switches language via setLang', () => {
        setLang('en');
        expect(getLang()).toBe('en');
        expect(t('menu.file')).toBe(en['menu.file']);
    });

    it('ignores unknown languages', () => {
        setLang('de');
        expect(getLang()).toBe('fr');
    });

    it('replaces placeholders', () => {
        expect(t('filesync.save_error', { error: 'boom' })).toBe(
            fr['filesync.save_error'].replace('{error}', 'boom')
        );
    });

    it('inserts values containing $ patterns literally', () => {
        setLang('en');
        expect(t('filesync.save_error', { error: "$&-$'-$`" })).toBe(
            en['filesync.save_error'].split('{error}').join("$&-$'-$`"),
        );
    });

    it('fr and en have exactly the same keys', () => {
        const frKeys = Object.keys(fr).sort();
        const enKeys = Object.keys(en).sort();
        expect(frKeys).toEqual(enKeys);
        expect(frKeys.length).toBeGreaterThan(0);
    });

    it('translates the backend keys in both locales', () => {
        // The Rust side embeds these JSON files: every key it uses must exist.
        const backendKeys = Object.keys(en).filter((key) => key.startsWith('backend.'));
        expect(backendKeys.length).toBeGreaterThan(0);
        for (const key of backendKeys) {
            expect(fr[key]).toBeTypeOf('string');
            expect(fr[key].length).toBeGreaterThan(0);
            expect(en[key].length).toBeGreaterThan(0);
        }
    });
});

describe('initI18n', () => {
    // Stubs configurables, réinstallés par chaque test.
    // `calls` records every invoke so the tests can assert the backend was told
    // the resolved language.
    const setup = ({ saved, invokeError, tauri, sysLang, navLang }) => {
        localStorage.store.clear();
        if (saved !== undefined) localStorage.setItem('lang', saved);
        const calls = [];
        globalThis.window = tauri ? {
            __TAURI__: {
                core: {
                    invoke: async (cmd, args) => {
                        calls.push({ cmd, args });
                        if (invokeError) throw new Error('invoke failed');
                        if (cmd === 'system_lang') return sysLang;
                        if (cmd === 'set_language') return undefined;
                        throw new Error('unknown command ' + cmd);
                    },
                },
            },
        } : {};
        Object.defineProperty(globalThis, 'navigator', {
            value: { language: navLang },
            configurable: true,
        });
        return calls;
    };

    it('uses the system lang from Tauri when nothing is saved', async () => {
        setup({ tauri: true, sysLang: 'en' });
        await initI18n();
        expect(getLang()).toBe('en');
    });

    it('maps a French system to fr', async () => {
        setup({ tauri: true, sysLang: 'fr' });
        await initI18n();
        expect(getLang()).toBe('fr');
    });

    it('tells the backend the resolved system language', async () => {
        const calls = setup({ tauri: true, sysLang: 'fr' });
        await initI18n();
        expect(calls).toContainEqual({ cmd: 'set_language', args: { lang: 'fr' } });
    });

    it('saved preference wins over system detection', async () => {
        setup({ tauri: true, sysLang: 'fr', saved: 'en' });
        await initI18n();
        expect(getLang()).toBe('en');
    });

    it('tells the backend the saved preference', async () => {
        const calls = setup({ tauri: true, sysLang: 'fr', saved: 'en' });
        await initI18n();
        expect(calls).toContainEqual({ cmd: 'set_language', args: { lang: 'en' } });
    });

    it('falls back to navigator.language without Tauri', async () => {
        const calls = setup({ tauri: false, navLang: 'fr-FR' });
        await initI18n();
        expect(getLang()).toBe('fr');
        expect(calls).toEqual([]);
    });

    it('defaults to en when invoke fails', async () => {
        setup({ tauri: true, invokeError: true, navLang: 'de-DE' });
        await initI18n();
        expect(getLang()).toBe('en');
    });
});

describe('setLang backend notification', () => {
    const tauriStub = () => {
        const calls = [];
        globalThis.window = {
            __TAURI__: {
                core: {
                    invoke: async (cmd, args) => {
                        calls.push({ cmd, args });
                    },
                },
            },
        };
        return calls;
    };

    it('sends the new language to the backend', async () => {
        const calls = tauriStub();
        setLang('en');
        await Promise.resolve();
        expect(calls).toContainEqual({ cmd: 'set_language', args: { lang: 'en' } });
    });

    it('does not notify the backend outside Tauri', async () => {
        globalThis.window = {};
        expect(() => setLang('fr')).not.toThrow();
        await Promise.resolve();
    });

    it('does not notify the backend for an unknown language', async () => {
        const calls = tauriStub();
        setLang('de');
        await Promise.resolve();
        expect(calls).toEqual([]);
    });
});
