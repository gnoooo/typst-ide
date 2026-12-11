import { describe, expect, it } from 'vitest';
import { readdirSync, readFileSync } from 'node:fs';

const themesDir = new URL('../../crates/app/themes/', import.meta.url);
const tokens = readFileSync(new URL('../src/css/tokens.css', import.meta.url), 'utf8');
const knownVariables = new Set(
  [...tokens.matchAll(/^\s*(--[\w-]+):/gm)].map((match) => match[1]),
);

describe('bundled themes', () => {
  it('uses valid documents and existing theme variables', () => {
    const files = readdirSync(themesDir).filter((file) => file.endsWith('.json'));
    expect(files.length).toBeGreaterThan(0);

    for (const file of files) {
      const doc = JSON.parse(readFileSync(new URL(file, themesDir), 'utf8'));
      expect(doc.format, file).toBe('typst-ide-color-scheme');
      expect(doc.formatVersion, file).toBe(1);
      expect(doc.name, file).toBeTruthy();

      const palettes = ['light', 'dark'].filter((mode) => doc[mode]);
      expect(palettes.length, file).toBeGreaterThan(0);
      for (const mode of palettes) {
        for (const required of ['--bg', '--text', '--accent', '--btn-primary-text']) {
          expect(doc[mode][required], `${file} ${mode} ${required}`).toBeTruthy();
        }
        for (const [key, value] of Object.entries(doc[mode])) {
          expect(knownVariables.has(key), `${file} ${mode} ${key}`).toBe(true);
          expect(value, `${file} ${mode} ${key}`).toMatch(/^#[0-9a-f]{6}([0-9a-f]{2})?$/i);
        }
      }
    }
  });
});
