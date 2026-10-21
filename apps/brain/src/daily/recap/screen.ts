import { capText, unavailable, type RecapItem, type RecapSource } from './types.js';

/** Apps read on screen by step 5; `google_calendar_web` is Google Agenda opened in the browser. */
export type ScreenApp = 'gmail' | 'whatsapp' | 'google_calendar_web';

/** Implemented by step 5 on top of machine control. */
export interface ScreenReader {
  read(app: ScreenApp, since: number, signal: AbortSignal): Promise<RecapItem[]>;
}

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
      const items = read.map(({ category: _ignored, weather: _none, ...i }): RecapItem => ({
        ...i,
        sourceId: id,
        text: capText(i.text),
        trusted: false,
        ...(event ? { kind: 'event', category: 'event' } : {}),
      }));
      return { status: 'ok', items };
    },
  };
}
