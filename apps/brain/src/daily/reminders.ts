import { recurrenceSchema, type Recurrence, type ReminderChannel, type ReminderState, type Weekday } from '@ifa/protocol';
import { epochToLocal, latestOccurrenceAtOrBefore, localToEpoch, nextOccurrence } from './time.js';

// Reminder state machine (pure). `nextFireAt` is the only clock the scheduler reads:
// scheduled → prealert instant (or due), prealerted → due, ringing → next follow-up (null once silent), else null.

const MIN = 60_000;

export interface ReminderRow {
  id: string;
  title: string;
  createdAt: number;
  updatedAt: number;
  dueAt: number;
  /** Wall-clock anchor in `tz`; for a recurring reminder, its first occurrence. */
  localTime: string;
  /** Zone `dueAt` was computed in. */
  tz: string;
  recurrence: Recurrence | null;
  prealertMin: number;
  channel: ReminderChannel;
  state: ReminderState;
  /** Follow-ups delivered since the ring. */
  repeats: number;
  nextFireAt: number | null;
  late: boolean;
  speechUnsafe: boolean;
  createdBy: 'user' | 'agent';
  turnId: string | null;
  taskId: string | null;
  /** Local date ('YYYY-MM-DD') of the last rung or done occurrence. */
  lastFiredDate: string | null;
}

export interface ReminderCfg {
  repeatMin: number;
  /** null: follow-ups until the reminder is done. */
  maxRepeats: number | null;
  snoozeMin: number;
  lateGraceMs: number;
}

/** Active reminders at most: every match, list scan and reconcile sees all of them. */
export const MAX_ACTIVE_REMINDERS = 500;

/** A new reminder past `MAX_ACTIVE_REMINDERS`. */
export class TooManyRemindersError extends Error {
  override name = 'TooManyRemindersError';
}

export const DEFAULT_REMINDER_CFG: ReminderCfg = { repeatMin: 10, maxRepeats: null, snoozeMin: 10, lateGraceMs: 120_000 };

export interface AlertSpec {
  type: 'prealert' | 'reminder' | 'followup';
  reminderId: string;
  /** The reminder's due instant. */
  at: number;
  late: boolean;
  /** Re-announcement of a card that may already be shown (brain restart): replaces it, never adds one. */
  superseded: boolean;
}

export type ReminderAction =
  | { action: 'done' }
  | { action: 'snooze'; minutes?: number }
  | { action: 'cancel' }
  | { action: 'reschedule'; at: number }
  /** Stops the current ring's follow-ups; the card stays ringing and later occurrences are kept. */
  | { action: 'silence' };

export interface NewReminder {
  id: string;
  title: string;
  at: number;
  recurrence?: Recurrence | null;
  prealertMin: number;
  channel: ReminderChannel;
  createdBy: 'user' | 'agent';
  speechUnsafe?: boolean;
  turnId?: string | null;
  taskId?: string | null;
}

const ACTIVE: readonly ReminderState[] = ['scheduled', 'prealerted', 'ringing'];
/** States the scheduler fires for. */
export const isActive = (s: ReminderState) => ACTIVE.includes(s);
/** States an action applies to. */
export const isActionable = (s: ReminderState) => isActive(s) || s === 'missed';

const localDate = (ms: number, tz: string) => epochToLocal(ms, tz).slice(0, 10);

/** Local date of the occurrence a recurring due instant belongs to (a snoozed ring still belongs to its day). */
const occurrenceDate = (r: ReminderRow, due: number, tz: string) =>
  localDate(latestOccurrenceAtOrBefore(r.recurrence!, r.localTime, due, tz) ?? due, tz);

/** Prealert instant when it is still ahead of `now`, else the due instant itself. */
function fireFor(due: number, prealertMin: number, now: number, prealert: boolean): number {
  const pre = due - prealertMin * MIN;
  return prealert && prealertMin > 0 && pre > now ? pre : due;
}

const WEEKDAYS: Weekday[] = ['su', 'mo', 'tu', 'we', 'th', 'fr', 'sa'];

/** A weekly anchor on a day the rule skips moves to the first listed day ("one Tuesday in two" set on a Wednesday). */
function firstOccurrenceLocal(r: Recurrence, local: string): string {
  if (r.freq !== 'weekly') return local;
  const t = new Date(`${local}:00Z`);
  for (let i = 0; i < 7 && !r.byWeekday!.includes(WEEKDAYS[t.getUTCDay()]!); i++) t.setUTCDate(t.getUTCDate() + 1);
  return t.toISOString().slice(0, 16);
}

/** A new row; throws RangeError on an invalid recurrence or one that ends before it starts. */
export function newReminder(input: NewReminder, now: number, tz: string): ReminderRow {
  const recurrence = input.recurrence ? recurrenceSchema.parse(input.recurrence) : null;
  let localTime = epochToLocal(input.at, tz);
  let dueAt = input.at;
  if (recurrence) {
    localTime = firstOccurrenceLocal(recurrence, localTime);
    dueAt = localToEpoch(localTime, tz);
    if (recurrence.until !== undefined && dueAt > recurrence.until) throw new RangeError('recurrence ends before it starts');
  }
  return {
    id: input.id,
    title: input.title,
    createdAt: now,
    updatedAt: now,
    dueAt,
    localTime,
    tz,
    recurrence,
    prealertMin: input.prealertMin,
    channel: input.channel,
    state: 'scheduled',
    repeats: 0,
    // Prealert only when created more than `prealertMin` before due.
    nextFireAt: fireFor(dueAt, input.prealertMin, now, true),
    late: false,
    speechUnsafe: input.speechUnsafe ?? false,
    createdBy: input.createdBy,
    turnId: input.turnId ?? null,
    taskId: input.taskId ?? null,
    lastFiredDate: null,
  };
}

/**
 * Next occurrence after `afterMs` in `tz`, skipping local dates already handled; null once past `until`.
 * Throws if the skips do not end (never expected: each skip moves at least one occurrence ahead).
 */
function nextDue(row: ReminderRow, afterMs: number, tz: string): number | null {
  let after = afterMs;
  for (let i = 0; i < 16; i++) {
    const next = nextOccurrence(row.recurrence!, row.localTime, after, tz);
    if (next === null || row.lastFiredDate === null || localDate(next, tz) > row.lastFiredDate) return next;
    after = next;
  }
  throw new RangeError('recurrence skips exhausted');
}

const isOccurrence = (r: ReminderRow) => latestOccurrenceAtOrBefore(r.recurrence!, r.localTime, r.dueAt, r.tz) === r.dueAt;

/**
 * A recurring reminder not yet rung follows the current zone: same local date and wall time, recomputed in `tz`.
 * A snoozed or rescheduled due time is an absolute instant and keeps it. One-offs and ringing rows are unchanged.
 */
export function rezone(r: ReminderRow, now: number, tz: string): ReminderRow {
  if (!r.recurrence || r.tz === tz || (r.state !== 'scheduled' && r.state !== 'prealerted')) return r;
  if (!isOccurrence(r)) return { ...r, tz, updatedAt: now };
  let due: number | null = localToEpoch(epochToLocal(r.dueAt, r.tz), tz);
  if (r.lastFiredDate !== null && localDate(due, tz) <= r.lastFiredDate) due = nextDue(r, due, tz);
  if (due === null) return { ...r, tz, state: 'done', nextFireAt: null, updatedAt: now };
  const prealert = r.state === 'scheduled' && r.nextFireAt !== null && r.nextFireAt < r.dueAt;
  return { ...r, tz, dueAt: due, nextFireAt: fireFor(due, r.prealertMin, now, prealert), updatedAt: now };
}

const repeatMs = (cfg: ReminderCfg) => Math.max(1, cfg.repeatMin) * MIN;

/**
 * When a ringing recurring row hands over to its next occurrence: that occurrence's prealert, or its due time
 * when the prealert would fall before the current one. Null for one-offs and past `until`.
 */
function rollover(r: ReminderRow): { at: number; due: number } | null {
  if (!r.recurrence) return null;
  const due = nextDue(r, r.dueAt, r.tz);
  if (due === null) return null;
  const pre = due - r.prealertMin * MIN;
  return { at: pre > r.dueAt ? pre : due, due };
}

/** Earliest of the next follow-up (none once silent) and the rollover to the next occurrence. */
function ringingFireAt(r: ReminderRow, now: number, cfg: ReminderCfg): number | null {
  const followup = cfg.maxRepeats !== null && r.repeats >= cfg.maxRepeats ? null : now + repeatMs(cfg);
  const roll = rollover(r)?.at ?? null;
  if (followup === null || roll === null) return followup ?? roll;
  return Math.min(followup, roll);
}

const missedId = (r: ReminderRow) => `${r.id.slice(0, 52)}~${r.lastFiredDate ?? localDate(r.dueAt, r.tz)}`;

export interface Advance {
  row: ReminderRow;
  fire: AlertSpec | null;
  /** History row for an occurrence that was never done, when a recurring reminder rolls over. */
  missed: ReminderRow | null;
}

/** Applies what is due at `now`: at most one alert per call, whatever the time missed. */
export function advance(r: ReminderRow, now: number, cfg: ReminderCfg, tz: string): Advance {
  if (r.nextFireAt === null || r.nextFireAt > now || !isActive(r.state)) return { row: r, fire: null, missed: null };
  const alert = (type: AlertSpec['type'], at: number, late: boolean): AlertSpec => ({
    type,
    reminderId: r.id,
    at,
    late,
    superseded: false,
  });

  if (r.state === 'ringing') {
    const roll = rollover(r);
    if (roll !== null && now >= roll.at) {
      // The next occurrence is due: the undone one becomes history and one fresh cycle starts (never two loops).
      const missed: ReminderRow = { ...r, id: missedId(r), recurrence: null, state: 'missed', late: true, nextFireAt: null, updatedAt: now };
      const fresh: ReminderRow = { ...r, state: 'scheduled', dueAt: roll.due, repeats: 0, late: false, nextFireAt: roll.at };
      const step = advance(fresh, now, cfg, tz);
      // The card on screen belongs to the same reminder: replace it.
      return { ...step, fire: step.fire && { ...step.fire, superseded: true }, missed };
    }
    if (cfg.maxRepeats !== null && r.repeats >= cfg.maxRepeats) return { row: { ...r, nextFireAt: roll?.at ?? null, updatedAt: now }, fire: null, missed: null };
    const row = { ...r, repeats: r.repeats + 1, updatedAt: now };
    return { row: { ...row, nextFireAt: ringingFireAt(row, now, cfg) }, fire: alert('followup', r.dueAt, false), missed: null };
  }

  let due = r.dueAt;
  if (r.recurrence && due < now) {
    // Missed occurrences collapse to the latest one; earlier ones are not rung.
    const latest = latestOccurrenceAtOrBefore(r.recurrence, r.localTime, now, tz);
    if (latest !== null && latest > due && (r.lastFiredDate === null || localDate(latest, tz) > r.lastFiredDate)) due = latest;
  }
  if (now < due) {
    // Only reachable from `scheduled` with a prealert instant.
    return { row: { ...r, state: 'prealerted', nextFireAt: due, updatedAt: now }, fire: alert('prealert', due, false), missed: null };
  }
  const late = now - due > cfg.lateGraceMs;
  const row: ReminderRow = {
    ...r,
    dueAt: due,
    state: 'ringing',
    repeats: 0,
    late,
    lastFiredDate: r.recurrence ? occurrenceDate(r, due, tz) : r.lastFiredDate,
    tz: r.recurrence ? tz : r.tz,
    updatedAt: now,
  };
  // Follow-ups count from the ring, so a late ring on wake is never followed by a burst.
  return { row: { ...row, nextFireAt: ringingFireAt(row, now, cfg) }, fire: alert('reminder', due, late), missed: null };
}

/** Owner or agent action on an active or missed reminder. */
export function act(r: ReminderRow, a: ReminderAction, now: number, cfg: ReminderCfg, tz: string): ReminderRow {
  const base = { ...r, repeats: 0, late: false, updatedAt: now };
  switch (a.action) {
    case 'done': {
      if (!r.recurrence) return { ...base, state: 'done', nextFireAt: null };
      // The next occurrence counts from the scheduled time, not from when the owner answered.
      const handled = { ...r, lastFiredDate: occurrenceDate(r, r.dueAt, r.tz) };
      const next = nextDue(handled, r.dueAt, tz);
      if (next === null) return { ...base, lastFiredDate: handled.lastFiredDate, state: 'done', nextFireAt: null };
      return {
        ...base,
        lastFiredDate: handled.lastFiredDate,
        tz,
        dueAt: next,
        state: 'scheduled',
        nextFireAt: fireFor(next, r.prealertMin, now, true),
      };
    }
    case 'snooze': {
      const due = now + Math.max(1, a.minutes ?? cfg.snoozeMin) * MIN;
      return { ...base, dueAt: due, state: 'scheduled', nextFireAt: due };
    }
    case 'cancel':
      return { ...base, state: 'cancelled', nextFireAt: null };
    case 'silence':
      return r.state === 'ringing' ? { ...r, nextFireAt: rollover(r)?.at ?? null, updatedAt: now } : r;
    case 'reschedule':
      return {
        ...base,
        dueAt: a.at,
        // A one-off's wall time follows the new instant; a recurring anchor stays.
        localTime: r.recurrence ? r.localTime : epochToLocal(a.at, tz),
        tz: r.recurrence ? r.tz : tz,
        state: 'scheduled',
        nextFireAt: fireFor(a.at, r.prealertMin, now, true),
      };
  }
}
