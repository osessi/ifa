import { z } from 'zod';
import { calendarChoices, CALENDAR_EVENTS_MAX, dayBounds, isPermissionError } from '../daily/recap/calendar.js';
import { epochToLocal } from '../daily/time.js';
import { ToolError, type ToolDeps, type ToolSpec } from './types.js';

const DAY = 86_400_000;
/** Days ahead the tool reads at most. */
const DAYS_AHEAD_MAX = 7;

const input = z.object({
  day: z
    .string()
    .regex(/^(?:today|tomorrow|\d{4}-\d{2}-\d{2})$/)
    .optional()
    .describe("'today' (défaut), 'tomorrow' ou une date AAAA-MM-JJ dans les 7 jours qui suivent."),
});
type Input = z.infer<typeof input>;

export interface CalendarDay {
  day: string;
  /** Local times `YYYY-MM-DDTHH:MM`. Titles and places are written by other people. */
  events: { title: string; start: string; end: string; allDay: boolean; location: string | null; calendar: string }[];
}

/** The owner's events of one day, from the native Calendar (once picked in the settings and allowed). */
export function calendarEventsTool(deps: ToolDeps): ToolSpec<Input, CalendarDay> {
  return {
    name: 'calendar_events',
    description: "Événements du calendrier de l'utilisateur pour un jour (aujourd'hui par défaut, jusqu'à 7 jours à l'avance).",
    risk: 'read',
    sideEffects: false,
    output: 'untrusted',
    source: 'calendar',
    input,
    summarize: () => 'Lire le calendrier',
    async run(i) {
      const choices = calendarChoices(deps.settings);
      if (!choices.has('macos')) {
        if (choices.has('google_web')) {
          throw new ToolError('needs_screen_control', 'Google Agenda se lit à l’écran : utilisez screen_read avec l’application Google Agenda.');
        }
        throw new ToolError('no_calendar_source', 'Aucun calendrier choisi : choisissez-en un dans les réglages d’Ifa.');
      }
      const tz = deps.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
      const now = deps.now().getTime();
      const today = epochToLocal(now, tz).slice(0, 10);
      const ahead = (n: number) => epochToLocal(dayBounds(today, tz)[0] + n * DAY + 12 * 3_600_000, tz).slice(0, 10);
      const day = i.day === undefined || i.day === 'today' ? today : i.day === 'tomorrow' ? ahead(1) : i.day;
      let bounds: [number, number];
      try {
        bounds = dayBounds(day, tz);
      } catch {
        throw new ToolError('invalid_day', 'Date invalide.');
      }
      if (day < today || day > ahead(DAYS_AHEAD_MAX)) {
        throw new ToolError('day_out_of_range', 'Calendrier lisible pour aujourd’hui et les 7 jours qui suivent seulement.');
      }
      const { status } = await deps.core.request('calendar.status', {});
      if (status !== 'granted') throw new ToolError('permission', 'Ifa n’a pas accès au calendrier : autorisez-le dans les réglages d’Ifa.');
      try {
        const { events } = await deps.core.request('calendar.events', { from: bounds[0], to: bounds[1], limit: CALENDAR_EVENTS_MAX });
        return {
          day,
          events: events.map((e) => ({
            title: e.title,
            start: epochToLocal(e.start, tz),
            end: epochToLocal(e.end, tz),
            allDay: e.allDay,
            location: e.location,
            calendar: e.calendar,
          })),
        };
      } catch (e) {
        if (isPermissionError(e)) throw new ToolError('permission', 'Ifa n’a pas accès au calendrier : autorisez-le dans les réglages d’Ifa.');
        throw e;
      }
    },
  };
}
