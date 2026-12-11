import { describe, it, expect, vi } from 'vitest';

class Range {
    constructor(a, b, c, d) { Object.assign(this, { startLineNumber: a, startColumn: b, endLineNumber: c, endColumn: d }); }
}
vi.mock('monaco-editor', () => ({
    Range,
    languages: { SymbolKind: { String: 14 }, registerDocumentSymbolProvider: vi.fn() },
}));

const { headingsOf, toSymbols } = await import('../src/js/outline.js');

describe('headingsOf', () => {
    it('reads markup headings with their level and line', () => {
        const src = '= Intro\ntext\n== Part *one*\n=== Deep <lbl>\n';
        expect(headingsOf(src)).toEqual([
            { level: 1, title: 'Intro', line: 1 },
            { level: 2, title: 'Part one', line: 3 },
            { level: 3, title: 'Deep', line: 4 },
        ]);
    });

    it('reads #heading calls', () => {
        expect(headingsOf('#heading(level: 2)[Methods]\n#heading[Top]')).toEqual([
            { level: 2, title: 'Methods', line: 1 },
            { level: 1, title: 'Top', line: 2 },
        ]);
    });

    it('skips raw blocks and comments', () => {
        const src = '```\n= not a heading\n```\n/*\n= nor this\n*/\n// = nor that\n= Real';
        expect(headingsOf(src)).toEqual([{ level: 1, title: 'Real', line: 8 }]);
    });

    it('ignores equals signs that are not headings', () => {
        expect(headingsOf('a = b\n==\n#let x = 1')).toEqual([]);
    });
});

describe('toSymbols', () => {
    const model = {
        getLineCount: () => 10,
        getLineMaxColumn: () => 5,
    };

    it('nests sections by level and closes them at the next sibling', () => {
        const symbols = toSymbols([
            { level: 1, title: 'A', line: 1 },
            { level: 2, title: 'A.1', line: 3 },
            { level: 2, title: 'A.2', line: 5 },
            { level: 1, title: 'B', line: 8 },
        ], model);
        expect(symbols.map(s => s.name)).toEqual(['A', 'B']);
        expect(symbols[0].children.map(s => s.name)).toEqual(['A.1', 'A.2']);
        expect(symbols[0].range.endLineNumber).toBe(7);
        expect(symbols[0].children[0].range.endLineNumber).toBe(4);
        expect(symbols[1].range.endLineNumber).toBe(10);
        expect('level' in symbols[0]).toBe(false);
    });
});
