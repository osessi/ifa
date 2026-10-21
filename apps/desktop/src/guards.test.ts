import { describe, expect, it } from 'vitest';

// Every source file of the desktop UI, as text (tests excluded).
const files = Object.entries(
  import.meta.glob<string>('./**/*.{ts,tsx,css}', { query: '?raw', import: 'default', eager: true }),
).filter(([path]) => !/\.test\.tsx?$/.test(path));

function offenders(pattern: RegExp, only: (path: string) => boolean = () => true): string[] {
  return files.filter(([path, src]) => only(path) && pattern.test(src)).map(([path]) => path);
}

describe('UI guards', () => {
  it('sees the sources', () => {
    expect(files.some(([p]) => p === './main.tsx')).toBe(true);
    expect(files.some(([p]) => p === './theme/tokens.css')).toBe(true);
  });

  it('no_html_sinks_in_desktop_src', () => {
    const sinks =
      /dangerouslySetInnerHTML|innerHTML|outerHTML|insertAdjacentHTML|\bhref\b|window\.open|<a[\s>]|plugin-shell/;
    expect(offenders(sinks)).toEqual([]);
  });

  it('colours_only_in_tokens', () => {
    // The always-dark graph and the orb's shader table keep their own palettes.
    const allowed = new Set(['./theme/tokens.css', './graph/theme.ts', './orb/look.ts']);
    expect(offenders(/#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(/, (p) => !allowed.has(p))).toEqual([]);
  });

  it('no_backdrop_filter', () => {
    expect(offenders(/backdrop-filter|backdropFilter/)).toEqual([]);
  });

  it('no_set_interval', () => {
    expect(offenders(/\bsetInterval\s*\(/)).toEqual([]);
  });

  it('destructive_uses_house_button', () => {
    expect(offenders(/btn-danger/)).toEqual([]);
  });
});
