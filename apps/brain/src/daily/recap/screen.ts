import { sourcePolicy } from '../../legba/sources.js';
import { ReadUnavailable } from '../../tasks/reader.js';
import type { SettingsReader } from '../../tools/types.js';
import { cleanText } from '../repo.js';
import { capText, unavailable, type RecapItem, type RecapSource, type UnavailableReason } from './types.js';

/** A screen read opens the app and reads up to 3 screens, one app at a time (the reader serialises them). */
export const SCREEN_COLLECT_TIMEOUT_MS = 90_000;
const SOURCE_RE = /^[a-z_]{1,32}$/;
const STRICTNESS = { online: 0, local: 1, refuse: 2 } as const;

/** Apps read on screen by step 5; `google_calendar_web` is Google Agenda opened in the browser. */
export type ScreenApp = 'gmail' | 'whatsapp' | 'google_calendar_web';

/** Implemented by step 5 on top of machine control. */
export interface ScreenReader {
  read(app: ScreenApp, since: number, signal: AbortSignal): Promise<RecapItem[]>;
}

/** Kinds a screen read may produce; anything else (reminder, weather…) becomes a message. */
const READ_KINDS: ReadonlySet<RecapItem['kind']> = new Set(['message', 'email', 'event']);

const LABELS: Record<ScreenApp, string> = { gmail: 'Gmail', whatsapp: 'WhatsApp', google_calendar_web: 'Google Agenda (navigateur)' };

/** Why a screen read did not happen, as the panel explains it (one sentence and the setting to change). */
const READ_REASONS: Readonly<Record<ReadUnavailable['reason'], UnavailableReason>> = {
  busy: 'busy',
  not_signed_in: 'not_signed_in',
  interrupted: 'interrupted',
  no_permission: 'permission',
  refused: 'refused',
  off: 'screen_off',
  error: 'error',
};

/**
 * Unavailable until a reader exists. What the reader returns is external text: never trusted, never pre-classified.
 * An item keeps the reader's source when it is stricter than the app's (e.g. WhatsApp seen in a Gmail view), so the
 * triage routes it by that source; never a looser one.
 */
export function screenSource(id: ScreenApp, reader: () => ScreenReader | null, settings: SettingsReader): RecapSource {
  const rank = (s: string) => STRICTNESS[sourcePolicy(settings, s)];
  const sourceOf = (i: RecapItem) => (typeof i.sourceId === 'string' && SOURCE_RE.test(i.sourceId) && rank(i.sourceId) > rank(id) ? i.sourceId : id);
  return {
    id,
    kind: 'screen',
    labelFr: LABELS[id],
    timeoutMs: SCREEN_COLLECT_TIMEOUT_MS,
    async collect(w, ctx) {
      const r = reader();
      if (!r) return unavailable('needs_screen_control');
      let read: RecapItem[];
      try {
        read = await r.read(id, w.since, ctx.signal);
      } catch (e) {
        // `busy`: the screen was held by the owner too long, the service tries this source again later.
        return unavailable(e instanceof ReadUnavailable ? READ_REASONS[e.reason] : 'error');
      }
      const event = id === 'google_calendar_web';
      const cut = (v: string | null | undefined, max: number) =>
        typeof v === 'string' ? Array.from(cleanText(v)).slice(0, max).join('') : null;
      // Protocol limits (title 200, sender 80); ids are namespaced so a reader cannot collide with another source.
      const items = read
        .filter((i) => Number.isSafeInteger(i.at) && i.at >= 0)
        .map(
          (i): RecapItem => ({
            sourceId: sourceOf(i),
            externalId: `${id}:${cut(String(i.externalId), 64)}`,
            at: i.at,
            kind: event ? 'event' : READ_KINDS.has(i.kind) ? i.kind : 'message',
            from: cut(i.from, 80),
            subject: cut(i.subject, 200),
            text: capText(String(i.text)),
            trusted: false,
            ...(event ? { category: 'event' as const } : {}),
          }),
        );
      return { status: 'ok', items };
    },
  };
}
