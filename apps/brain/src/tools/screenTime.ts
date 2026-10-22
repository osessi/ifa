import { z } from 'zod';
import { appScreenTime, screenTime } from '../memory/activity.js';
import { localDayStart, resolveWhen } from '../memory/dates.js';
import { readMemorySettings } from '../memory/settings.js';
import { dayKey } from '../memory/summaries.js';
import { ToolError, type ToolDeps, type ToolMemory, type ToolSpec } from './types.js';
import { currentOs, VOCAB_FR } from '../platform.js';
/** Words for this machine (tool descriptions stay fixed for the process). */
const V = VOCAB_FR[currentOs()];

export const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

/** `[from, to)` of local day `YYYY-MM-DD` in `timeZone`; `null` if the date does not exist. */
export function dayRange(key: string, timeZone: string): { from: number; to: number } | null {
  const [y, m, d] = key.split('-').map(Number) as [number, number, number];
  const from = localDayStart(y, m, d, timeZone);
  const next = new Date(Date.UTC(y, m - 1, d + 1));
  const to = localDayStart(next.getUTCFullYear(), next.getUTCMonth() + 1, next.getUTCDate(), timeZone);
  return from === null || to === null ? null : { from, to };
}

/** A range as the model reads it: first and last local day. */
export const shownRange = (r: { from: number; to: number }, timeZone: string) => ({
  from: dayKey(r.from, timeZone),
  to: dayKey(Math.max(r.from, r.to - 1), timeZone),
});

export const zoneOf = (deps: ToolDeps) => deps.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;

const input = z.object({
  day: z
    .union([z.enum(['today', 'yesterday']), z.string().regex(DATE_RE)])
    .optional()
    .describe('Jour : today, yesterday ou AAAA-MM-JJ ; défaut today.'),
  when: z.string().trim().min(1).max(100).optional().describe('Période en mots, ex. « la semaine dernière » (remplace day).'),
  app: z.string().trim().min(1).max(64).optional().describe("Nom de l'application, pour son temps seul."),
});
type Input = z.infer<typeof input>;

export interface ScreenTimeOutput {
  range: { from: string; to: string };
  /** The app asked for (its matches are in `apps`). */
  app?: string;
  totalMinutes: number;
  apps: { app: string; minutes: number }[];
}

export function screenTimeTool(deps: ToolDeps, memory: ToolMemory): ToolSpec<Input, ScreenTimeOutput> {
  return {
    name: 'screen_time',
    description: `Temps d'écran par application sur un jour ou une période (données qui ne quittent pas ${V.theComputer}).`,
    risk: 'read',
    sideEffects: false,
    // App names and window titles come from the screen; activity is local-only data.
    output: 'untrusted',
    source: 'activity',
    input,
    summarize: (i) => (i.app ? `Temps d’écran sur ${i.app}` : "Temps d'écran"),
    async run(i: Input) {
      if (!readMemorySettings(deps.settings).activityEnabled) {
        throw new ToolError('disabled', 'Le suivi du temps d’écran est désactivé dans les réglages d’Ifa.');
      }
      const tz = zoneOf(deps);
      const now = deps.now();
      let range: { from: number; to: number } | null;
      if (i.when) {
        range = resolveWhen(i.when, now, tz);
        if (!range) throw new ToolError('invalid', 'Période non comprise.');
      } else {
        const today = dayKey(now.getTime(), tz);
        const key = i.day === undefined || i.day === 'today' ? today : i.day === 'yesterday' ? dayKey(dayRange(today, tz)!.from - 1, tz) : i.day;
        range = dayRange(key, tz);
        if (!range) throw new ToolError('invalid', 'Date invalide.');
      }
      const st = i.app ? appScreenTime(memory.db, range, i.app) : screenTime(memory.db, range);
      return {
        range: shownRange(range, tz),
        ...(i.app ? { app: i.app } : {}),
        totalMinutes: st.totalMinutes,
        apps: st.apps.map((a) => ({ app: a.app, minutes: a.minutes })),
      };
    },
  };
}
