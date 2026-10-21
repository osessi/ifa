import { z } from 'zod';
import { dayBounds } from '../daily/recap/calendar.js';
import { epochToLocal } from '../daily/time.js';
import { ToolError, type ToolDeps, type ToolSpec } from './types.js';

const DAY = 86_400_000;
const TOP_APPS = 5;

const input = z.object({
  range: z
    .string()
    .regex(/^(?:today|yesterday|week|\d{4}-\d{2}-\d{2})$/)
    .describe("'today', 'yesterday', 'week' (les 7 derniers jours) ou une date AAAA-MM-JJ."),
  app: z.string().trim().min(1).max(64).optional().describe("Nom de l'application, pour son temps seul."),
});
type Input = z.infer<typeof input>;

export type ScreenTimeOutput =
  | { from: string; to: string; total: string; apps: { app: string; time: string }[] }
  | { from: string; to: string; app: string; total: string };

/** `2 h 05 min`, `45 min`. */
export function duration(ms: number): string {
  const min = Math.round(ms / 60_000);
  const h = Math.floor(min / 60);
  return h === 0 ? `${min} min` : `${h} h ${String(min % 60).padStart(2, '0')} min`;
}

/** Time spent in front of each app (tracked by Ifa on this Mac; app name and duration only). */
export function screenTimeTool(deps: ToolDeps): ToolSpec<Input, ScreenTimeOutput> {
  return {
    name: 'screen_time',
    description:
      "Temps d'écran de l'utilisateur sur ce Mac : durée totale et applications les plus utilisées, pour aujourd'hui, " +
      'hier, les 7 derniers jours ou une date ; avec app, le temps passé sur cette application.',
    risk: 'read',
    sideEffects: false,
    // App names are other vendors' strings.
    output: 'untrusted',
    source: 'activity',
    input,
    summarize: (i) => (i.app ? `Temps d’écran sur ${i.app}` : 'Temps d’écran'),
    async run(i) {
      if (!deps.daily) throw new ToolError('unavailable', 'Le temps d’écran n’est pas disponible.');
      if (deps.settings.get('activity.enabled') === false) {
        throw new ToolError('disabled', 'Le suivi du temps d’écran est désactivé dans les réglages d’Ifa.');
      }
      const tz = deps.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
      const now = deps.now().getTime();
      const today = epochToLocal(now, tz).slice(0, 10);
      // Noon of the day `n` days before today: always inside that local day, whatever the DST shift.
      const daysAgo = (n: number) => epochToLocal(dayBounds(today, tz)[0] + 12 * 3_600_000 - n * DAY, tz).slice(0, 10);
      const [first, last] =
        i.range === 'today' ? [today, today] : i.range === 'yesterday' ? [daysAgo(1), daysAgo(1)] : i.range === 'week' ? [daysAgo(6), today] : [i.range, i.range];
      let from: number;
      let to: number;
      try {
        from = dayBounds(first, tz)[0];
        to = Math.min(dayBounds(last, tz)[1], now);
      } catch {
        throw new ToolError('invalid_day', 'Date invalide.');
      }
      if (epochToLocal(from, tz).slice(0, 10) !== first) throw new ToolError('invalid_day', 'Date invalide.');
      const { totalMs, byApp } = deps.daily.screenTime({ from, to: Math.max(from, to) });
      if (i.app) {
        const q = i.app.toLowerCase();
        const exact = byApp.filter((a) => a.name.toLowerCase() === q || a.bundleId.toLowerCase() === q);
        const hits = exact.length > 0 ? exact : byApp.filter((a) => a.name.toLowerCase().includes(q));
        return {
          from: first,
          to: last,
          app: hits.length === 1 ? hits[0]!.name : i.app,
          total: duration(hits.reduce((sum, a) => sum + a.ms, 0)),
        };
      }
      return {
        from: first,
        to: last,
        total: duration(totalMs),
        apps: byApp.slice(0, TOP_APPS).map((a) => ({ app: a.name, time: duration(a.ms) })),
      };
    },
  };
}
