import { describe, it, expect, vi } from 'vitest';

vi.mock('../src/i18n/index.js', () => ({
    t: (k, p) => `${k}:${p.words}/${p.chars}`,
    getLang: () => 'en',
}));

const { countWords, proseOf, formatCount } = await import('../src/js/word-count.js');

describe('countWords', () => {
    it('counts plain prose', () => {
        expect(countWords('Hello world, this is Typst.').words).toBe(5);
    });

    it('ignores headings markers, emphasis and list markers', () => {
        const src = '= Introduction\n\nSome *bold* and _italic_ text.\n- first item\n+ second';
        expect(countWords(src).words).toBe(9);
    });

    it('ignores comments but keeps URLs', () => {
        expect(countWords('one // two three\n/* four */ five').words).toBe(2);
        expect(countWords('see https://typst.app now').words).toBeGreaterThanOrEqual(3);
    });

    it('ignores math, raw and code rules', () => {
        const src = '#set text(lang: "fr")\n#let x = 1\nA $x^2 + y$ B `code here` C\n```rust\nfn main() {}\n```';
        expect(countWords(src).words).toBe(3);
    });

    it('ignores rules spanning several lines, except their content blocks', () => {
        expect(countWords('#set text(\n  font: "Arial (old",\n  size: 11pt,\n)\nTwo words').words).toBe(2);
        expect(countWords('#show: t.with(\n  title: [My title :(],\n  author: "Jean Paul",\n)\nTwo words').words).toBe(4);
        expect(countWords('#let a = [\n  #set text(red)\n  three more words\n]\nTwo words').words).toBe(5);
    });

    it('drops only the first line of a rule being typed', () => {
        expect(countWords('#set text(\nTwo words').words).toBe(2);
    });

    it('does not take escaped signs for math, raw text or comments', () => {
        expect(countWords('Costs 5\\$ and then 10\\$ more').words).toBe(6);
        expect(countWords('A $x \\$ y$ B').words).toBe(2);
        expect(countWords('one \\` two ` three').words).toBe(3);
    });

    it('keeps the text of content blocks and drops the call arguments', () => {
        const src = '#emph[two words] #figure(image("a.png"), caption: [A nice caption])';
        expect(countWords(src).words).toBe(5);
    });

    it('drops labels and references', () => {
        expect(countWords('See @fig-1 and <intro> here').words).toBe(3);
    });

    it('counts accented words as one word', () => {
        expect(countWords("L'été déjà passé").words).toBe(3);
    });

    it('returns zero for an empty source', () => {
        expect(countWords('')).toEqual({ words: 0, chars: 0 });
        expect(proseOf(undefined)).toBe('');
    });

    it('formats the count with the selection variant', () => {
        expect(formatCount({ words: 1234, chars: 5 })).toBe('status.words:1,234/5');
        expect(formatCount({ words: 2, chars: 9 }, true)).toBe('status.words_selected:2/9');
    });
});
