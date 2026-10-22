import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const ROOT = fileURLToPath(new URL('.', import.meta.url));
const SINKS = [
  'dangerouslySetInnerHTML',
  'innerHTML',
  'outerHTML',
  'insertAdjacentHTML',
  '<a ',
  'href=',
  'window.open',
  'plugin-shell',
  'localStorage',
  'sessionStorage',
  'indexedDB',
  'navigator.clipboard',
];

function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name);
    if (e.isDirectory()) return sources(p);
    return /\.tsx?$/.test(e.name) && !/\.test\.tsx?$/.test(e.name) ? [p] : [];
  });
}

describe('graph sources', () => {
  it('graph_dir_has_no_html_sinks', () => {
    const files = sources(ROOT);
    expect(files.length).toBeGreaterThan(0);
    const hits = files.flatMap((f) => {
      const src = readFileSync(f, 'utf8');
      return SINKS.filter((s) => src.includes(s)).map((s) => `${f}: ${s}`);
    });
    expect(hits).toEqual([]);
  });
});
