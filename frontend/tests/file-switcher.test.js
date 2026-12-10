/**
 * tests/file-switcher.test.js
 *  Listing and filtering of the toolbar file switcher (Ctrl+P).
 */
import { describe, it, expect, vi } from 'vitest';

vi.mock('../src/i18n/index.js', () => ({ t: (k) => k }));
vi.mock('../src/js/project.js', () => ({ getCurrentProject: () => null, onProjectChange: vi.fn(), onSaved: vi.fn() }));
vi.mock('../src/js/toolbar.js', () => ({ closeDropdowns: vi.fn() }));
vi.mock('../src/js/editor.js', () => ({ getEditor: () => null }));
vi.mock('../src/js/workspace.js', () => ({}));

const { typFiles, filterPaths } = await import('../src/js/file-switcher.js');

const entry = (relative_path, is_dir = false) => ({
    relative_path,
    is_dir,
    extension: relative_path.split('.').pop(),
});

describe('file switcher', () => {
    it('lists .typ files only, main first, root before subfolders', () => {
        const entries = [
            entry('chapters', true),
            entry('chapters/tools.typ'),
            entry('chapters/intro.typ'),
            entry('assets/logo.svg'),
            entry('biblio.bib'),
            entry('appendix.typ'),
            entry('main.typ'),
        ];
        expect(typFiles(entries, 'main.typ')).toEqual([
            'main.typ',
            'appendix.typ',
            'chapters/intro.typ',
            'chapters/tools.typ',
        ]);
    });

    it('filters on every word, case-insensitively', () => {
        const paths = ['main.typ', 'chapters/intro.typ', 'chapters/tools.typ'];
        expect(filterPaths(paths, '')).toEqual(paths);
        expect(filterPaths(paths, 'CHAP')).toEqual(['chapters/intro.typ', 'chapters/tools.typ']);
        expect(filterPaths(paths, 'chap tool')).toEqual(['chapters/tools.typ']);
        expect(filterPaths(paths, 'nothing')).toEqual([]);
    });
});
