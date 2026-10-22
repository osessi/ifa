import type { ScreenObservation } from '../legba/screen.js';
import { appIdKey, currentOs, type Os } from '../platform.js';

export type CatalogId = 'gmail' | 'whatsapp' | 'google_calendar_web' | 'youtube';
/** A trusted start: a URL opened by the core (`screen.open_url`) or an app opened by name. */
export type Start = { kind: 'url'; url: string } | { kind: 'app'; name: string };

/** A known app: how to reach it and how private it is. Never a site-specific feature. */
export interface CatalogApp {
  id: CatalogId;
  labelFr: string;
  /** Privacy source (owner's per-source choice). */
  source: string;
  itemKind: 'email' | 'message' | 'event' | null;
  /** App ids on this OS (`bundlesByOs[currentOs()]`): bundle ids, `.exe` names or package families, desktop ids. */
  bundles: readonly string[];
  bundlesByOs: Readonly<Record<Os, readonly string[]>>;
  /** Page hosts; subdomains match too. */
  hosts: readonly string[];
  /** Whole-word names in an app name or window title; substrings of a bundle id. */
  names: readonly string[];
  /** Bare start page (core allowlist, no card); searches are typed on screen afterwards. */
  start(): Start;
  /** Typing must look human (messaging apps). */
  humanPace: boolean;
  aliases: readonly string[];
}

const OS = currentOs();
const NONE: Readonly<Record<Os, readonly string[]>> = { macos: [], windows: [], linux: [] };
const perOs = (b: Readonly<Record<Os, readonly string[]>>) => ({ bundles: b[OS], bundlesByOs: b });

/** The app ids of `app` on `os`. */
export const bundlesFor = (app: CatalogApp, os: Os): readonly string[] => app.bundlesByOs[os];

export const CATALOG: readonly CatalogApp[] = [
  {
    id: 'gmail',
    labelFr: 'Gmail',
    source: 'gmail',
    itemKind: 'email',
    ...perOs(NONE),
    hosts: ['mail.google.com'],
    names: ['Gmail'],
    start: () => ({ kind: 'url', url: 'https://mail.google.com/mail/u/0/#inbox' }),
    humanPace: true,
    aliases: ['mail', 'mails', 'email', 'emails', 'e-mail', 'courriel', 'courriels'],
  },
  {
    id: 'whatsapp',
    labelFr: 'WhatsApp',
    source: 'whatsapp',
    itemKind: 'message',
    ...perOs({
      macos: ['net.whatsapp.WhatsApp', 'desktop.WhatsApp'],
      // Desktop installer, Microsoft Store package family and the Store app's executable (lower case, as the core gives them).
      windows: ['whatsapp.exe', '5319275a.whatsappdesktop_cv1g1gvanyjgm', 'whatsapp.root.exe'],
      // No official Linux app: the common wrappers of WhatsApp Web.
      linux: ['whatsapp', 'whatsapp-for-linux', 'com.github.eneshecan.whatsappforlinux', 'com.rtosta.zapzap'],
    }),
    hosts: ['web.whatsapp.com'],
    names: ['WhatsApp'],
    // The desktop app; reads pick Desktop or Web from `tasks.whatsapp_client` (`TaskReader`).
    start: () => ({ kind: 'app', name: 'WhatsApp' }),
    humanPace: true,
    aliases: ['wa', 'whatsap'],
  },
  {
    id: 'google_calendar_web',
    labelFr: 'Google Agenda',
    source: 'google_calendar_web',
    itemKind: 'event',
    ...perOs(NONE),
    hosts: ['calendar.google.com'],
    names: ['Google Agenda', 'Google Calendar'],
    start: () => ({ kind: 'url', url: 'https://calendar.google.com/calendar/r/agenda' }),
    humanPace: false,
    aliases: ['agenda', 'google calendar', 'calendar', 'calendrier'],
  },
  {
    id: 'youtube',
    labelFr: 'YouTube',
    source: 'youtube',
    itemKind: null,
    ...perOs(NONE),
    hosts: ['youtube.com'],
    names: ['YouTube'],
    start: () => ({ kind: 'url', url: 'https://www.youtube.com/' }),
    humanPace: false,
    aliases: ['yt'],
  },
];

/** Apps known by bundle only (same table as step 6's `sourceForApp`). */
export const BUNDLE_SOURCES: Readonly<Record<string, string>> = { 'com.apple.MobileSMS': 'messages', 'com.apple.mail': 'mail' };

/** Lower case, no accents, single spaces. */
const fold = (s: string) =>
  s
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .trim()
    .replace(/\s+/g, ' ');

export function catalogApp(nameOrAlias: string): CatalogApp | null {
  const name = fold(nameOrAlias);
  if (!name) return null;
  return CATALOG.find((a) => [a.id, a.labelFr, ...a.names, ...a.aliases].some((n) => fold(n) === name)) ?? null;
}

export function sourceForBundle(bundleId: string): string | null {
  const id = appIdKey(OS, bundleId);
  const app = CATALOG.find((a) => a.bundles.some((b) => appIdKey(OS, b) === id));
  if (app) return app.source;
  return Object.entries(BUNDLE_SOURCES).find(([b]) => appIdKey(OS, b) === id)?.[1] ?? null;
}

function hostOf(url: string | null): string | null {
  if (!url) return null;
  try {
    return new URL(url).hostname.toLowerCase();
  } catch {
    return null;
  }
}

const escape = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
/** `name` as a whole word (letters and digits around it do not count as a match). */
const wordRe = (name: string) => new RegExp(`(^|[^\\p{L}\\p{N}])${escape(fold(name))}($|[^\\p{L}\\p{N}])`, 'u');
/** Each default-catalog app with its name regexes, built once. */
const NAME_RES = new Map(CATALOG.map((a) => [a, a.names.map(wordRe)]));

/**
 * Every source the screen may show: the core's tag, the bundle, the page host (or a subdomain),
 * each catalog name found in the bundle id (as a substring, like step 4), each one-word catalog
 * name inside the app name (as a substring: letters may touch it, `WhatsApp聊天`) and each
 * whole-word catalog name in the app name or window title. Names only add candidates; the caller applies
 * the strictest policy, so a looser match never hides a stricter one.
 */
export function sourcesOfObservation(obs: ScreenObservation, catalog: readonly CatalogApp[] = CATALOG): string[] {
  const found = new Set<string>();
  if (obs.source) found.add(obs.source);
  const bundle = obs.app.bundleId ?? '';
  const byBundle = bundle ? sourceForBundle(bundle) : null;
  if (byBundle) found.add(byBundle);
  const host = hostOf(obs.url);
  if (host) for (const a of catalog) if (a.hosts.some((h) => host === h || host.endsWith(`.${h}`))) found.add(a.source);
  const folded = [obs.app.name, obs.windowTitle ?? ''].map(fold);
  const bundleId = bundle.toLowerCase();
  for (const a of catalog) {
    const res = NAME_RES.get(a) ?? a.names.map(wordRe);
    const inBundle = bundleId !== '' && a.names.some((n) => bundleId.includes(fold(n)));
    const inAppName = a.names.some((n) => !fold(n).includes(' ') && folded[0]!.includes(fold(n)));
    if (inBundle || inAppName || res.some((re) => folded.some((t) => re.test(t)))) found.add(a.source);
  }
  return [...found];
}
