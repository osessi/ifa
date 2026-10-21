import type { ScreenObservation } from '../legba/screen.js';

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
  bundles: readonly string[];
  /** Page hosts; subdomains match too. */
  hosts: readonly string[];
  /** Whole-word names in an app name or window title. */
  names: readonly string[];
  start(query?: string): Start;
  /** Typing must look human (messaging apps). */
  humanPace: boolean;
  aliases: readonly string[];
}

const withQuery = (query: string | undefined, plain: string, search: (q: string) => string): Start => {
  const q = query?.trim();
  return { kind: 'url', url: q ? search(encodeURIComponent(q)) : plain };
};

export const CATALOG: readonly CatalogApp[] = [
  {
    id: 'gmail',
    labelFr: 'Gmail',
    source: 'gmail',
    itemKind: 'email',
    bundles: [],
    hosts: ['mail.google.com'],
    names: ['Gmail'],
    start: (q) => withQuery(q, 'https://mail.google.com/mail/u/0/#inbox', (e) => `https://mail.google.com/mail/u/0/#search/${e}`),
    humanPace: true,
    aliases: ['mail', 'mails', 'email', 'emails', 'e-mail', 'courriel', 'courriels'],
  },
  {
    id: 'whatsapp',
    labelFr: 'WhatsApp',
    source: 'whatsapp',
    itemKind: 'message',
    bundles: ['net.whatsapp.WhatsApp', 'desktop.WhatsApp'],
    hosts: ['web.whatsapp.com'],
    names: ['WhatsApp'],
    // shortcut: always the desktop app; Task 7 picks Desktop or Web from `tasks.whatsapp_client`.
    start: () => ({ kind: 'app', name: 'WhatsApp' }),
    humanPace: true,
    aliases: ['wa', 'whatsap'],
  },
  {
    id: 'google_calendar_web',
    labelFr: 'Google Agenda',
    source: 'google_calendar_web',
    itemKind: 'event',
    bundles: [],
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
    bundles: [],
    hosts: ['youtube.com'],
    names: ['YouTube'],
    start: (q) => withQuery(q, 'https://www.youtube.com/', (e) => `https://www.youtube.com/results?search_query=${e}`),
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
  const id = bundleId.toLowerCase();
  const app = CATALOG.find((a) => a.bundles.some((b) => b.toLowerCase() === id));
  if (app) return app.source;
  return Object.entries(BUNDLE_SOURCES).find(([b]) => b.toLowerCase() === id)?.[1] ?? null;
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
/** `name` as a whole word of `text` (letters and digits around it do not count as a match). */
const hasWord = (text: string, name: string) => new RegExp(`(^|[^\\p{L}\\p{N}])${escape(fold(name))}($|[^\\p{L}\\p{N}])`, 'u').test(fold(text));

/**
 * Precise source of what the screen shows: the core's tag first; else the bundle, then the page
 * host (or a subdomain), then a whole-word catalog name in the bundle id, app name or window title.
 * Fails toward the catalog source: a window merely named WhatsApp is routed as WhatsApp.
 */
export function sourceOfObservation(obs: ScreenObservation, catalog: readonly CatalogApp[] = CATALOG): string | null {
  if (obs.source) return obs.source;
  const bundle = obs.app.bundleId ?? '';
  const byBundle = bundle ? sourceForBundle(bundle) : null;
  if (byBundle) return byBundle;
  const host = hostOf(obs.url);
  const byHost = host ? catalog.find((a) => a.hosts.some((h) => host === h || host.endsWith(`.${h}`))) : undefined;
  if (byHost) return byHost.source;
  // Dots split a bundle id into words (`desktop.WhatsApp.Beta`).
  const texts = [bundle, obs.app.name, obs.windowTitle ?? ''];
  return catalog.find((a) => a.names.some((n) => texts.some((t) => hasWord(t, n))))?.source ?? null;
}
