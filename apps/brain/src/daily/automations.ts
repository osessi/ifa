import { automationScheduleSchema, type AutomationSchedule } from '@ifa/protocol';
import { epochToLocal, latestOccurrenceAtOrBefore, localToEpoch, nextOccurrence, parseWhen } from './time.js';

// When an automation runs: pure schedule math over the reminders' wall-clock helpers (`time.ts`).

/** Automations kept at most (active and paused). */
export const MAX_AUTOMATIONS = 50;
/** Two runs of one automation are never closer. */
export const MIN_INTERVAL_MS = 15 * 60_000;
/** Runs started in any 24 hours, all automations together. */
export const MAX_RUNS_PER_DAY = 48;
/** One run at most this long, then it fails. */
export const RUN_TIMEOUT_MS = 10 * 60_000;
/** A run that could not start on time may still start this late (`automations.catchup_h`). */
export const DEFAULT_CATCHUP_MS = 3 * 3_600_000;
/** Later than this after its time, a run is a catch-up. */
const LATE_MS = 60_000;
const DAY_MIN = 24 * 60;

export class TooManyAutomationsError extends Error {
  constructor() {
    super('too many automations');
    this.name = 'TooManyAutomationsError';
  }
}

export type ScheduleError = 'too_frequent' | 'past' | 'invalid' | 'too_far';

/** What the schedule math needs of an automation (`schedule` null: an event automation, never scheduled). */
export interface Scheduled {
  schedule: AutomationSchedule | null;
  createdAt: number;
}

const minuteOfDay = (t: string) => Number(t.slice(0, 2)) * 60 + Number(t.slice(3));

/** The first day of a repeat: its date, else the day it was created (in the current zone). */
const anchorDay = (a: Scheduled, tz: string) => a.schedule?.date ?? epochToLocal(a.createdAt, tz).slice(0, 10);

/**
 * A schedule the owner may store: well-formed, times at least 15 min apart (across midnight too for a repeat), every
 * one-off time in the future (≤ 5 years), and at least one run left.
 */
export function validateSchedule(s: AutomationSchedule, now: Date, tz: string): { ok: true } | { ok: false; code: ScheduleError } {
  const parsed = automationScheduleSchema.safeParse(s);
  if (!parsed.success) {
    const gap = parsed.error.issues.some((i) => i.path[0] === 'times' && i.code === 'custom');
    return { ok: false, code: gap ? 'too_frequent' : 'invalid' };
  }
  const { times, date, repeat } = parsed.data;
  if (repeat !== null && times.length > 1 && DAY_MIN - minuteOfDay(times.at(-1)!) + minuteOfDay(times[0]!) < MIN_INTERVAL_MS / 60_000) {
    return { ok: false, code: 'too_frequent' };
  }
  if (repeat === null) {
    for (const t of times) {
      const r = parseWhen({ at: `${date}T${t}` }, now, tz);
      if (!r.ok) return r;
    }
  } else if (date !== null) {
    // The first day may be today or earlier; only its shape and distance matter.
    try {
      localToEpoch(`${date}T00:00`, tz);
    } catch {
      return { ok: false, code: 'invalid' };
    }
    const far = parseWhen({ at: `${date}T00:00` }, now, tz);
    if (!far.ok && far.code === 'too_far') return far;
  }
  try {
    if (nextRunAt({ schedule: parsed.data, createdAt: now.getTime() }, now.getTime(), tz) === null) return { ok: false, code: 'past' };
  } catch {
    return { ok: false, code: 'invalid' };
  }
  return { ok: true };
}

/** The earliest run strictly after `afterMs` over all the times, on the wall clock of `tz`; null when none is left. */
export function nextRunAt(a: Scheduled, afterMs: number, tz: string): number | null {
  if (a.schedule === null) return null;
  const { times, date, repeat } = a.schedule;
  let best: number | null = null;
  for (const t of times) {
    const next = repeat === null ? localToEpoch(`${date}T${t}`, tz) : nextOccurrence(repeat, `${anchorDay(a, tz)}T${t}`, afterMs, tz);
    if (next !== null && next > afterMs && (best === null || next < best)) best = next;
  }
  return best;
}

/** The latest run at or before `atMs` (several missed runs collapse to this one); null before the first. */
export function latestRunAtOrBefore(a: Scheduled, atMs: number, tz: string): number | null {
  if (a.schedule === null) return null;
  const { times, date, repeat } = a.schedule;
  let best: number | null = null;
  for (const t of times) {
    const ms =
      repeat === null
        ? localToEpoch(`${date}T${t}`, tz)
        : latestOccurrenceAtOrBefore(repeat, `${anchorDay(a, tz)}T${t}`, atMs, tz);
    if (ms !== null && ms <= atMs && ms >= a.createdAt - LATE_MS && (best === null || ms > best)) best = ms;
  }
  return best;
}

/**
 * A due run starts if still within the catch-up window; a late one also needs room before the automation's next run
 * (never two runs closer than `MIN_INTERVAL_MS`). Otherwise it is missed.
 */
export function onDue(a: Scheduled, scheduledAt: number, now: number, cfg: { catchupMs: number; timeZone: string }): 'run' | 'missed' {
  if (now - scheduledAt > cfg.catchupMs) return 'missed';
  if (now - scheduledAt > LATE_MS) {
    const next = nextRunAt(a, now, cfg.timeZone);
    if (next !== null && next - now < MIN_INTERVAL_MS) return 'missed';
  }
  return 'run';
}
