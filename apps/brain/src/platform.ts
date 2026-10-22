import type { HardwareInfo } from '@ifa/protocol';
import { metalUsable } from './models/local/tiers.js';

/** The desktop OS the brain runs on. Per-OS differences are data (lists, words), not behaviour branches. */
export type Os = 'macos' | 'windows' | 'linux';

/** From `process.platform`; `IFA_TEST_OS` overrides it only under Vitest (`NODE_ENV === 'test'`). */
export function currentOs(): Os {
  const forced = process.env.NODE_ENV === 'test' ? process.env.IFA_TEST_OS : undefined;
  if (forced === 'macos' || forced === 'windows' || forced === 'linux') return forced;
  if (process.platform === 'win32') return 'windows';
  if (process.platform === 'linux') return 'linux';
  return 'macos';
}

const BROWSER_PROFILES_WINDOWS = [
  '~/AppData/Local/Google/Chrome',
  '~/AppData/Local/Microsoft/Edge',
  '~/AppData/Local/BraveSoftware',
  '~/AppData/Roaming/Mozilla/Firefox',
  '~/AppData/Roaming/Opera Software',
  '~/AppData/Local/Vivaldi',
];

const DENIED_PATHS: Record<Os, readonly string[]> = {
  macos: ['~/.ssh', '~/.gnupg', '~/Library/Keychains'],
  windows: [
    '~/.ssh',
    '~/.gnupg',
    '~/AppData/Roaming/Microsoft/Credentials',
    '~/AppData/Local/Microsoft/Credentials',
    '~/AppData/Roaming/Microsoft/Protect',
    '~/AppData/Roaming/Microsoft/Crypto',
    '~/AppData/Local/Microsoft/Vault',
    ...BROWSER_PROFILES_WINDOWS,
  ],
  linux: [
    '~/.ssh',
    '~/.gnupg',
    '~/.local/share/keyrings',
    '~/.pki',
    '~/.mozilla',
    '~/.config/google-chrome',
    '~/.config/chromium',
    '~/.config/BraveSoftware',
    '~/.config/microsoft-edge',
    '~/.local/share/kwalletd',
    '~/.password-store',
    // Flatpak and snap apps' data (Ubuntu's Firefox and Chromium are snaps; password managers from Flathub).
    '~/.var/app',
    '~/snap',
  ],
};

/** Legba's default denied paths (`~` = the owner's home). */
export const deniedPathsFor = (os: Os): readonly string[] => DENIED_PATHS[os];

/**
 * Comparison key of a path (never for opening it), mirror of the core's `path_key` (same fixtures). macOS: lower
 * case. Linux: unchanged. Windows: `\\?\` and `\\?\UNC\` prefixes dropped, `/` read as `\`, repeated separators
 * collapsed, the trailing dots and spaces Windows ignores dropped from each component, a stream suffix dropped
 * (`x::$DATA`, `dir::$INDEX_ALLOCATION` and `x:name` all name `x`), lower case; a drive root keeps its separator.
 * Legba refuses stream spellings before comparing; the key only makes them equal. 8.3 short names are not expanded
 * here: compare real paths.
 */
export function pathKey(os: Os, p: string): string {
  if (os === 'linux') return p;
  if (os === 'macos') return p.toLowerCase();
  const s = p.replace(/\//g, '\\');
  let unc = false;
  let rest = s;
  if (s.startsWith('\\\\?\\UNC\\')) [unc, rest] = [true, s.slice(8)];
  else if (s.startsWith('\\\\?\\')) rest = s.slice(4);
  else if (s.startsWith('\\\\')) [unc, rest] = [true, s.slice(2)];
  const parts = rest
    .split('\\')
    // `:` is only legal as the drive's, in the first component of a drive path: the rest is a stream suffix.
    .map((c, i) => (i > 0 || unc ? c.split(':')[0]! : c))
    .map((c) => (c === '.' || c === '..' ? c : c.replace(/[. ]+$/, '')))
    .filter((c) => c !== '');
  let key = (unc ? '\\\\' : '') + parts.join('\\');
  if (parts.length === 1 && !unc && key.endsWith(':')) key += '\\';
  return key.toLowerCase();
}

export interface VocabFr {
  computer: string;
  /** Without its article, like « Finder ». */
  fileManager: string;
  strongAuth: string;
  settingsApp: string;
  /** With its article, for running text: « le Mac », « l’ordinateur ». */
  theComputer: string;
  ofTheComputer: string;
  thisComputer: string;
  theFileManager: string;
}

/** Words the French prompts and tool descriptions use for the machine. */
export const VOCAB_FR: Record<Os, VocabFr> = {
  macos: {
    computer: 'Mac',
    fileManager: 'Finder',
    strongAuth: 'Touch ID',
    settingsApp: 'Réglages Système',
    theComputer: 'le Mac',
    ofTheComputer: 'du Mac',
    thisComputer: 'ce Mac',
    theFileManager: 'le Finder',
  },
  windows: {
    computer: 'PC',
    fileManager: 'Explorateur de fichiers',
    strongAuth: 'Windows Hello',
    settingsApp: 'Paramètres Windows',
    theComputer: 'le PC',
    ofTheComputer: 'du PC',
    thisComputer: 'ce PC',
    theFileManager: 'l’Explorateur de fichiers',
  },
  linux: {
    computer: 'ordinateur',
    fileManager: 'gestionnaire de fichiers',
    strongAuth: 'votre mot de passe',
    // GNOME's name; KDE calls it « Configuration du système ».
    settingsApp: 'Paramètres',
    theComputer: 'l’ordinateur',
    ofTheComputer: 'de l’ordinateur',
    thisComputer: 'cet ordinateur',
    theFileManager: 'le gestionnaire de fichiers',
  },
};

/**
 * Comparison form of an app id, mirror of the core's `normalize_app_id`: trimmed, lower case. Windows keeps the file
 * name of an executable path and an AUMID's package family (`…!App` dropped). Linux also drops a directory and
 * `.desktop`, and reads a snap's `<app>_<app>` as `<app>` (`firefox_firefox` → `firefox`), so the lists cover snaps.
 */
export function appIdKey(os: Os, id: string): string {
  let k = id.trim().toLowerCase();
  if (os === 'macos') return k;
  if (os === 'windows') return k.split(/[\\/]/).pop()!.split('!')[0]!;
  k = k.slice(k.lastIndexOf('/') + 1).replace(/\.desktop$/, '');
  const snap = /^([^_]+)_\1$/.exec(k);
  return snap ? snap[1]! : k;
}

export const primaryModifier = (os: Os): 'cmd' | 'ctrl' => (os === 'macos' ? 'cmd' : 'ctrl');

/** How the screen prompt tells the model to spell shortcuts (the macOS prompt predates it and does not carry it). */
export function shortcutSyntaxFr(os: Os): string {
  switch (os) {
    case 'macos':
      return 'Raccourcis : cmd+…, option+…, ctrl+…, shift+… (par exemple cmd+c).';
    case 'windows':
      return 'Raccourcis : ctrl+…, alt+…, win+…, shift+… (par exemple ctrl+c) ; jamais cmd.';
    case 'linux':
      return 'Raccourcis : ctrl+…, alt+…, super+…, shift+… (par exemple ctrl+c) ; jamais cmd.';
  }
}

/** llama.cpp binary for this machine: Metal when usable, Vulkan with at least 4 GB of video memory, else CPU. */
export function gpuBackend(hw: HardwareInfo): 'metal' | 'vulkan' | false {
  if (metalUsable(hw)) return 'metal';
  if (hw.gpu === 'vulkan' && (hw.vramGb ?? 0) >= 4) return 'vulkan';
  return false;
}
