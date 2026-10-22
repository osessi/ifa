import { RemoteError } from '../../rpc/server.js';
import type { CoreClient, SettingsReader } from '../../tools/types.js';
import { epochToLocal, localToEpoch } from '../time.js';
import { screenSource, type ScreenReader } from './screen.js';
import { capText, unavailable, type RecapItem, type RecapSource } from './types.js';

/** Calendars the owner picked in the settings; none is read before that. */
export type CalendarChoice = 'macos' | 'google_web';

/** `calendar.sources`: an array of choices; anything else (or nothing) means none. */
export function calendarChoices(settings: SettingsReader): Set<CalendarChoice> {
  const raw = settings.get('calendar.sources');
  return new Set(Array.isArray(raw) ? raw.filter((c): c is CalendarChoice => c === 'macos' || c === 'google_web') : []);
}

/** Events per read at most. */
export const CALENDAR_EVENTS_MAX = 100;

/** Local day `YYYY-MM-DD` → [its start, the next day's start] in epoch ms (DST-safe). RangeError if invalid. */
export function dayBounds(day: string, timeZone: string): [number, number] {
  const from = localToEpoch(`${day}T00:00`, timeZone);
  const next = epochToLocal(localToEpoch(`${day}T12:00`, timeZone) + 86_400_000, timeZone).slice(0, 10);
  return [from, localToEpoch(`${next}T00:00`, timeZone)];
}

/** The core's permission refusal (`PlatformError::InvalidInput("permission")`). */
export const isPermissionError = (e: unknown) => e instanceof RemoteError && e.code === -32020;

/**
 * The native Calendar (EventKit; Google, iCloud and Exchange accounts added in macOS show up there): today's events.
 * Invitations are written by other people, so nothing here is trusted.
 */
export function calendarSource(deps: { core: CoreClient; settings: SettingsReader; timeZone: () => string }): RecapSource {
  return {
    id: 'calendar',
    kind: 'system',
    labelFr: 'Calendrier',
    available: (settings) => calendarChoices(settings).has('macos'),
    async collect(w) {
      if (!calendarChoices(deps.settings).has('macos')) return { status: 'ok', items: [] };
      try {
        const { status } = await deps.core.request('calendar.status', {});
        if (status !== 'granted') return unavailable('permission');
        const tz = deps.timeZone();
        const [from, to] = dayBounds(epochToLocal(w.until, tz).slice(0, 10), tz);
        const { events } = await deps.core.request('calendar.events', { from, to, limit: CALENDAR_EVENTS_MAX });
        const items = events.map(
          (e): RecapItem => ({
            sourceId: 'calendar',
            externalId: `event:${e.id}`,
            at: e.start,
            kind: 'event',
            from: null,
            subject: e.title,
            text: capText(e.location ? `${e.title} (${e.location})` : e.title),
            trusted: false,
            category: 'event',
          }),
        );
        return { status: 'ok', items };
      } catch (e) {
        return unavailable(isPermissionError(e) ? 'permission' : 'error');
      }
    },
  };
}

/** Both calendar sources; each is enabled only once the owner picked it (`calendar.sources`). */
export function calendarRecapSources(deps: {
  core: CoreClient;
  settings: SettingsReader;
  timeZone: () => string;
  screenReader: () => ScreenReader | null;
  /** Each Google Agenda read: shared with the « N minutes before » automations (never a read of their own). */
  onRead?: (items: RecapItem[]) => void;
}): RecapSource[] {
  const web = screenSource('google_calendar_web', deps.screenReader, deps.settings);
  const collect: RecapSource['collect'] = async (w, ctx) => {
    const r = await web.collect(w, ctx);
    if (r.status === 'ok') deps.onRead?.(r.items);
    return r;
  };
  return [calendarSource(deps), { ...web, collect, available: (settings) => calendarChoices(settings).has('google_web') }];
}
