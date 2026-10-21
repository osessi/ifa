import { cleanText } from '../repo.js';
import { capText, unavailable, type RecapItem, type RecapSource } from './types.js';

/** Apps read on screen by step 5; `google_calendar_web` is Google Agenda opened in the browser. */
export type ScreenApp = 'gmail' | 'whatsapp' | 'google_calendar_web';

/** Implemented by step 5 on top of machine control. */
export interface ScreenReader {
  read(app: ScreenApp, since: number, signal: AbortSignal): Promise<RecapItem[]>;
}

/** Kinds a screen read may produce; anything else (reminder, weather…) becomes a message. */
const READ_KINDS: ReadonlySet<RecapItem['kind']> = new Set(['message', 'email', 'event']);

const LABELS: Record<ScreenApp, string> = { gmail: 'Gmail', whatsapp: 'WhatsApp', google_calendar_web: 'Google Agenda (navigateur)' };

/** Unavailable until a reader exists. What the reader returns is external text: never trusted, never pre-classified. */
export function screenSource(id: ScreenApp, reader: () => ScreenReader | null): RecapSource {
  return {
    id,
    kind: 'screen',
    labelFr: LABELS[id],
    async collect(w, ctx) {
      const r = reader();
      if (!r) return unavailable('needs_screen_control');
      let read: RecapItem[];
      try {
        read = await r.read(id, w.since, ctx.signal);
      } catch {
        return unavailable('error');
      }
      const event = id === 'google_calendar_web';
      const cut = (v: string | null | undefined, max: number) =>
        typeof v === 'string' ? Array.from(cleanText(v)).slice(0, max).join('') : null;
      // Protocol limits (title 200, sender 80); ids are namespaced so a reader cannot collide with another source.
      const items = read
        .filter((i) => Number.isSafeInteger(i.at) && i.at >= 0)
        .map(
          (i): RecapItem => ({
            sourceId: id,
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
