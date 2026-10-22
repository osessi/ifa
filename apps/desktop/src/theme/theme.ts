import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

/** Setting `ui.theme`: follow macOS (default) or force a theme. The graph stays dark. */
export type ThemePref = 'system' | 'light' | 'dark';
export const THEME_KEY = 'ui.theme';

/** Setting `ui.accent`: indigo ink (default), brass, the macOS accent colour, laterite. */
export const ACCENTS = ['indigo', 'brass', 'system', 'laterite'] as const;
export type AccentPref = (typeof ACCENTS)[number];
export const ACCENT_KEY = 'ui.accent';

/** Mirror of the core's `A11yPrefs` (macOS accessibility display options). */
export interface A11yPrefs {
  reduceMotion: boolean;
  increaseContrast: boolean;
  reduceTransparency: boolean;
}

const SETTINGS_DEADLINE_MS = 300;

const NO_PREFS: A11yPrefs = { reduceMotion: false, increaseContrast: false, reduceTransparency: false };

interface Root {
  dataset: DOMStringMap;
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
}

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
