import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

/** Setting `ui.theme`: follow macOS (default) or force a theme. The graph stays dark. */
export type ThemePref = 'system' | 'light' | 'dark';
export const THEME_KEY = 'ui.theme';

/** Setting `ui.accent`: indigo ink (default), brass, a fixed blue, laterite, the macOS accent colour. */
export const ACCENTS = ['indigo', 'brass', 'blue', 'laterite', 'system'] as const;
export type AccentPref = (typeof ACCENTS)[number];
export const ACCENT_KEY = 'ui.accent';

/** Mirror of the core's `A11yPrefs` (macOS accessibility display options). */
export interface A11yPrefs {
  reduceMotion: boolean;
  increaseContrast: boolean;
  reduceTransparency: boolean;
  /** The macOS accent colour (sRGB 0–255, Graphite included), as the core read it; absent when unknown. */
  accent?: readonly [number, number, number] | null;
}

const SETTINGS_DEADLINE_MS = 300;

const NO_PREFS: A11yPrefs = { reduceMotion: false, increaseContrast: false, reduceTransparency: false, accent: null };

interface Root {
  dataset: DOMStringMap;
  style?: Pick<CSSStyleDeclaration, 'setProperty' | 'removeProperty'>;
}

const docRoot = (): Root => document.documentElement;

function setFlag(root: Root, name: string, value: string | null) {
  if (value === null) delete root.dataset[name];
  else root.dataset[name] = value;
}

export function themePref(v: unknown): ThemePref {
  return v === 'light' || v === 'dark' ? v : 'system';
}

export function accentPref(v: unknown): AccentPref {
  return ACCENTS.includes(v as AccentPref) ? (v as AccentPref) : 'indigo';
}

/** `data-theme` on the root; absent for `system` (the media query decides). */
export function applyTheme(pref: ThemePref, root: Root = docRoot()) {
  setFlag(root, 'theme', pref === 'system' ? null : pref);
}

/** `data-accent` on the root; absent for the default accent. */
export function applyAccent(pref: AccentPref, root: Root = docRoot()) {
  setFlag(root, 'accent', pref === 'indigo' ? null : pref);
}

export function applyA11y(p: A11yPrefs, root: Root = docRoot()) {
  setFlag(root, 'reduceMotion', p.reduceMotion ? '' : null);
  setFlag(root, 'contrast', p.increaseContrast ? 'more' : null);
  setFlag(root, 'reduceTransparency', p.reduceTransparency ? '' : null);
  applySystemAccent(p.accent ?? null, root);
}

const hex2 = (n: number) => Math.round(Math.min(255, Math.max(0, n))).toString(16).padStart(2, '0');
export const rgbHex = ([r, g, b]: readonly [number, number, number]) => `#${hex2(r)}${hex2(g)}${hex2(b)}`;

/** Luminance of the `--text-on-light` token (keep in step with tokens.css). */
const TEXT_ON_LIGHT_LUMINANCE = 0.0123;

/** Relative luminance (WCAG) of an sRGB 0–255 colour. */
function luminance(c: readonly [number, number, number]): number {
  const [r, g, b] = c.map((v) => {
    const s = v / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/**
 * The macOS accent as `--system-accent` (used by the « Couleur de macOS » accent), with a readable
 * text colour on it: dark text on light accents (yellow, Graphite's light greys), white otherwise.
 */
export function applySystemAccent(c: readonly [number, number, number] | null, root: Root = docRoot()) {
  if (!root.style) return;
  if (!c) {
    root.style.removeProperty('--system-accent');
    root.style.removeProperty('--system-on-accent');
    return;
  }
  root.style.setProperty('--system-accent', rgbHex(c));
  // White, as macOS draws it, unless the dark text reads clearly better (yellow, Graphite).
  const l = luminance(c);
  const onWhite = 1.05 / (l + 0.05);
  const onDark = (l + 0.05) / (TEXT_ON_LIGHT_LUMINANCE + 0.05);
  root.style.setProperty('--system-on-accent', onDark < onWhite * 1.25 ? 'var(--knob)' : 'var(--text-on-light)');
}

/** The macOS accents by name, as System Settings shows them (Graphite is grey). */
const MAC_ACCENTS: readonly (readonly [MacAccent, readonly [number, number, number]])[] = [
  ['blue', [0, 122, 255]],
  ['purple', [149, 61, 150]],
  ['pink', [247, 79, 158]],
  ['red', [224, 56, 62]],
  ['orange', [247, 130, 27]],
  ['yellow', [255, 198, 0]],
  ['green', [98, 186, 70]],
  ['graphite', [140, 140, 140]],
];
export type MacAccent = 'blue' | 'purple' | 'pink' | 'red' | 'orange' | 'yellow' | 'green' | 'graphite';

/** The name of the macOS accent nearest to `c` (the system reports a colour, not its name). */
export function macAccentName(c: readonly [number, number, number]): MacAccent {
  const d = (k: readonly [number, number, number]) => (k[0] - c[0]) ** 2 + (k[1] - c[1]) ** 2 + (k[2] - c[2]) ** 2;
  return MAC_ACCENTS.reduce((best, cur) => (d(cur[1]) < d(best[1]) ? cur : best))[0];
}

const isRgb = (v: unknown): v is [number, number, number] =>
  Array.isArray(v) && v.length === 3 && v.every((n) => Number.isInteger(n) && n >= 0 && n <= 255);

const media = (q: string) => (typeof matchMedia === 'function' ? matchMedia(q) : null);

/**
 * Calls `onChange` with the combined preferences: the core's read (once, then its
 * `a11y-prefs` event) or-ed with the web media queries for motion and contrast. The first call
 * comes once the core answered (or refused). Returns the unsubscribe function.
 */
export function subscribeA11y(onChange: (p: A11yPrefs) => void): () => void {
  let core = NO_PREFS;
  let ready = false;
  const motion = media('(prefers-reduced-motion: reduce)');
  const contrast = media('(prefers-contrast: more)');
  const emit = () => {
    if (!ready) return;
    onChange({
      reduceMotion: core.reduceMotion || !!motion?.matches,
      increaseContrast: core.increaseContrast || !!contrast?.matches,
      reduceTransparency: core.reduceTransparency,
      accent: isRgb(core.accent) ? core.accent : null,
    });
  };
  void invoke<A11yPrefs>('a11y_prefs')
    .then((p) => (core = p ?? NO_PREFS))
    .catch(() => undefined)
    .finally(() => {
      ready = true;
      emit();
    });
  const unlisten = listen<A11yPrefs>('a11y-prefs', (e) => {
    core = e.payload ?? NO_PREFS;
    emit();
  });
  motion?.addEventListener('change', emit);
  contrast?.addEventListener('change', emit);
  return () => {
    motion?.removeEventListener('change', emit);
    contrast?.removeEventListener('change', emit);
    void unlisten.then((f) => f()).catch(() => undefined);
  };
}

/** Current accessibility preferences, for components that animate in code (the orb). */
export function useA11y(): A11yPrefs {
  const [prefs, setPrefs] = useState(NO_PREFS);
  useEffect(() => subscribeA11y(setPrefs), []);
  return prefs;
}

/** Core event sent to every window when an appearance setting is saved (`settings_set`). */
export const APPEARANCE_EVENT = 'appearance';

/** Calls `onChange` with each saved appearance setting (theme, accent, orb eyes and rest). */
export function onAppearance(onChange: (key: string, value: unknown) => void): () => void {
  const off = listen<{ key?: unknown; value?: unknown } | null>(APPEARANCE_EVENT, (e) => {
    if (typeof e.payload?.key === 'string') onChange(e.payload.key, e.payload.value);
  });
  // A window that may not listen keeps what it applied at start.
  off.catch(() => undefined);
  return () => void off.then((f) => f()).catch(() => undefined);
}

/** Keeps the root's theme and accent on the saved settings, live (no restart). */
export function followAppearance(root: Root = docRoot()): () => void {
  return onAppearance((key, value) => {
    if (key === THEME_KEY) applyTheme(themePref(value), root);
    if (key === ACCENT_KEY) applyAccent(accentPref(value), root);
  });
}

/**
 * Applies the saved theme and accent and the accessibility preferences to the root, and keeps
 * the latter in sync; resolves once all are applied (before the first render). Windows that
 * cannot read settings keep the defaults.
 */
export async function startAppearance(): Promise<void> {
  // A busy brain never holds the first paint back: past the deadline the defaults apply.
  const deadline = new Promise<null>((resolve) => setTimeout(() => resolve(null), SETTINGS_DEADLINE_MS));
  const read = (key: string) =>
    Promise.race([invoke<unknown>('settings_get', { key }).catch(() => null), deadline]);
  const [theme, accent] = await Promise.all([read(THEME_KEY), read(ACCENT_KEY)]);
  applyTheme(themePref(theme));
  applyAccent(accentPref(accent));
  followAppearance();
  await new Promise<void>((resolve) =>
    subscribeA11y((p) => {
      applyA11y(p);
      resolve();
    }),
  );
}
