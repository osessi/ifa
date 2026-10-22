import { describe, expect, it } from 'vitest';
import tokensCss from './tokens.css?raw';
import { contrastRatio, parseRules, parseTokens, type TokenSet } from './contrast';
import { EASING, MOTION, duration } from './motion';
import { accentPref, applyA11y, applyAccent, applySystemAccent, applyTheme, macAccentName, themePref, ACCENTS } from './theme';

const tokens = parseTokens(tokensCss);
const SETS = ['light', 'dark', 'light-more', 'dark-more'] as const;
const accentSets = (accent: string) => [`light-${accent}`, `dark-${accent}`] as const;

function expectContrast(set: TokenSet, fg: string, bg: string, min: number) {
  const ratio = contrastRatio(set[fg]!, set[bg]!);
  expect(ratio, `${fg} on ${bg}: ${ratio.toFixed(2)}`).toBeGreaterThanOrEqual(min);
}

describe('tokens', () => {
  it('contrast ratio of known pairs', () => {
    expect(contrastRatio('#000000', '#FFFFFF')).toBeCloseTo(21, 1);
    expect(contrastRatio('#FFFFFF', '#FFFFFF')).toBeCloseTo(1, 5);
  });

  it('text_tokens_meet_contrast', () => {
    for (const name of SETS) {
      const t = tokens[name]!;
      for (const bg of ['--bg', '--surface', '--surface-2']) expectContrast(t, '--text', bg, 4.5);
      // Secondary text is never set on --surface-2.
      for (const bg of ['--bg', '--surface']) expectContrast(t, '--text-2', bg, 4.5);
      expectContrast(t, '--on-accent', '--accent', 4.5);
      expectContrast(t, '--accent-fg', '--bg', 4.5);
      for (const fg of ['--danger', '--warn', '--ok']) expectContrast(t, fg, '--surface', 4.5);
      expectContrast(t, '--text-3', '--surface', 3);
    }
  });

  it('every hex accent option meets contrast in both themes', () => {
    for (const accent of ACCENTS.filter((a) => a !== 'indigo' && a !== 'system')) {
      for (const name of accentSets(accent)) {
        const t = tokens[name]!;
        expectContrast(t, '--on-accent', '--accent', 4.5);
        expectContrast(t, '--accent-fg', '--bg', 4.5);
      }
    }
  });

  it('the forced dark theme repeats the system dark theme exactly', () => {
    const rules = parseRules(tokensCss);
    const pairs: [string, string][] = [
      ['@media (prefers-color-scheme: dark) :root:not([data-theme="light"])', ':root[data-theme="dark"]'],
      [
        '@media (prefers-color-scheme: dark) :root[data-contrast="more"]:not([data-theme="light"])',
        ':root[data-theme="dark"][data-contrast="more"]',
      ],
      ...ACCENTS.filter((a) => a !== 'indigo').map(
        (a): [string, string] => [
          `@media (prefers-color-scheme: dark) :root[data-accent="${a}"]:not([data-theme="light"])`,
          `:root[data-theme="dark"][data-accent="${a}"]`,
        ],
      ),
    ];
    for (const [system, forced] of pairs) {
      expect(rules[system], system).toBeDefined();
      expect(rules[system]).toEqual(rules[forced]);
    }
  });

  it('reduced transparency turns every glass token opaque', () => {
    const glass = Object.keys(tokens.light!).filter((k) => k.startsWith('--glass'));
    expect(glass.length).toBeGreaterThan(0);
    const opaque = parseRules(tokensCss)[':root[data-reduce-transparency]']!;
    for (const k of glass) expect(opaque[k], k).toMatch(/^var\(--(bg|surface|surface-2)\)$/);
  });
});

describe('motion', () => {
  it('motion_mirrors_tokens', () => {
    for (const [name, ms] of Object.entries(MOTION)) {
      expect(tokens.light![`--dur-${name}`], name).toBe(`${ms}ms`);
    }
    for (const [name, curve] of Object.entries(EASING)) {
      expect(tokens.light![`--ease-${name}`], name).toBe(curve);
    }
  });

  it('reduced_motion_zeroes_durations', () => {
    for (const name of Object.keys(MOTION) as (keyof typeof MOTION)[]) {
      expect(duration(name, true)).toBe(0);
      expect(duration(name, false)).toBe(MOTION[name]);
    }
    const rules = parseRules(tokensCss);
    for (const sel of ['@media (prefers-reduced-motion: reduce) :root', ':root[data-reduce-motion]']) {
      for (const name of Object.keys(MOTION)) expect(rules[sel]?.[`--dur-${name}`], sel).toBe('0ms');
    }
  });
});

describe('theme', () => {
  const root = () => ({ dataset: {} as DOMStringMap });

  it('apply_theme_sets_attribute', () => {
    const r = root();
    applyTheme('dark', r);
    expect(r.dataset.theme).toBe('dark');
    applyTheme('light', r);
    expect(r.dataset.theme).toBe('light');
    applyTheme('system', r);
    expect('theme' in r.dataset).toBe(false);
  });

  it('accent attribute is absent for the default', () => {
    const r = root();
    applyAccent('brass', r);
    expect(r.dataset.accent).toBe('brass');
    applyAccent('indigo', r);
    expect('accent' in r.dataset).toBe(false);
  });

  it('unknown stored values fall back to the defaults', () => {
    expect(themePref('dark')).toBe('dark');
    expect(themePref('sepia')).toBe('system');
    expect(themePref(null)).toBe('system');
    expect(accentPref('laterite')).toBe('laterite');
    expect(accentPref(42)).toBe('indigo');
  });

  it('apply_a11y toggles each attribute', () => {
    const r = root();
    applyA11y({ reduceMotion: true, increaseContrast: true, reduceTransparency: true }, r);
    expect(r.dataset).toEqual({ reduceMotion: '', contrast: 'more', reduceTransparency: '' });
    applyA11y({ reduceMotion: false, increaseContrast: false, reduceTransparency: false }, r);
    expect(r.dataset).toEqual({});
  });

  it('macos_accent_is_carried_named_and_readable', () => {
    const props = new Map<string, string>();
    const root = { dataset: {} as DOMStringMap, style: { setProperty: (k: string, v: string) => void props.set(k, v), removeProperty: (k: string) => (props.delete(k), '') } };
    applySystemAccent([0, 122, 255], root);
    expect(props.get('--system-accent')).toBe('#007aff');
    expect(props.get('--system-on-accent')).toBe('var(--knob)');
    // Light accents (yellow, light greys) take dark text.
    applySystemAccent([255, 198, 0], root);
    expect(props.get('--system-on-accent')).toBe('var(--text-on-light)');
    applyA11y({ reduceMotion: false, increaseContrast: false, reduceTransparency: false, accent: null }, root);
    expect(props.has('--system-accent')).toBe(false);
    applySystemAccent([140, 140, 140], root);
    expect(props.get('--system-on-accent')).toBe('var(--text-on-light)');
    expect(macAccentName([140, 140, 140])).toBe('graphite');
    expect(macAccentName([10, 132, 255])).toBe('blue');
    expect(macAccentName([255, 79, 158])).toBe('pink');
    expect(ACCENTS).toEqual(['indigo', 'brass', 'blue', 'laterite', 'system']);
  });
});

