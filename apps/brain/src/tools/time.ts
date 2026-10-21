import { z } from 'zod';
import type { ToolDeps, ToolSpec } from './types.js';

export interface TimeNow {
  /** Heure locale avec son décalage : `2026-10-20T10:00:00+01:00`. */
  iso: string;
  /** Jour de la semaine en français. */
  weekday: string;
  timezone: string;
}

const pad = (n: number) => String(Math.abs(n)).padStart(2, '0');

/** Heure locale de `date` dans `timeZone`, au format ISO 8601 avec décalage. */
export function localIso(date: Date, timeZone: string): string {
  const parts = Object.fromEntries(
    new Intl.DateTimeFormat('en-CA', {
      timeZone,
      hourCycle: 'h23',
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
    })
      .formatToParts(date)
      .map((p) => [p.type, p.value]),
  ) as Record<string, string>;
  const wall = Date.UTC(+parts.year!, +parts.month! - 1, +parts.day!, +parts.hour!, +parts.minute!, +parts.second!);
  const offset = Math.round((wall - Math.floor(date.getTime() / 1000) * 1000) / 60_000);
  const sign = offset < 0 ? '-' : '+';
  const local = `${parts.year}-${parts.month}-${parts.day}T${parts.hour}:${parts.minute}:${parts.second}`;
  return `${local}${sign}${pad(Math.trunc(offset / 60))}:${pad(offset % 60)}`;
}

export function timeNowTool(deps: ToolDeps): ToolSpec<Record<string, never>, TimeNow> {
  return {
    name: 'time_now',
    description: "Date et heure locales de l'utilisateur, avec le jour de la semaine et le fuseau horaire.",
    risk: 'read',
    sideEffects: false,
    output: 'trusted',
    input: z.object({}),
    summarize: () => "Lire l'heure",
    async run() {
      const timezone = deps.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
      const now = deps.now();
      return {
        iso: localIso(now, timezone),
        weekday: new Intl.DateTimeFormat('fr-FR', { timeZone: timezone, weekday: 'long' }).format(now),
        timezone,
      };
    },
  };
}
