import type { Recurrence, Weekday } from '@ifa/protocol';

// Local wall-clock times are 'YYYY-MM-DDTHH:mm' strings; zone math goes through Intl only (no date library).

const MIN = 60_000;
const DAY = 86_400_000;
const LOCAL_RE = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/;
const WEEKDAYS: Weekday[] = ['mo', 'tu', 'we', 'th', 'fr', 'sa', 'su'];

type Parts = { y: number; m: number; d: number; h: number; mi: number };

const formatters = new Map<string, Intl.DateTimeFormat>();
function formatter(timeZone: string): Intl.DateTimeFormat {
  let f = formatters.get(timeZone);
  if (!f) {
    // Throws RangeError on an unknown zone.
    f = new Intl.DateTimeFormat('en-US', {
      timeZone,
      hourCycle: 'h23',
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
    });
    formatters.set(timeZone, f);
  }
  return f;
}

/** Wall-clock parts as if they were UTC, in ms (Date.UTC maps years < 100 to 19xx, setUTCFullYear does not). */
function wallMs({ y, m, d, h, mi }: Parts): number {
  const t = new Date(0);
  t.setUTCFullYear(y, m - 1, d);
  t.setUTCHours(h, mi, 0, 0);
  return t.getTime();
}

function partsAt(ms: number, timeZone: string): Parts {
  const p: Record<string, number> = {};
  for (const { type, value } of formatter(timeZone).formatToParts(ms)) p[type] = Number(value);
  return { y: p.year!, m: p.month!, d: p.day!, h: p.hour!, mi: p.minute! };
}

/** Zone offset at instant `ms`, minute precision. */
function offsetAt(ms: number, timeZone: string): number {
  const atMinute = Math.floor(ms / MIN) * MIN;
  return wallMs(partsAt(atMinute, timeZone)) - atMinute;
}

const daysInMonth = (y: number, m: number) => new Date(wallMs({ y, m: m + 1, d: 0, h: 0, mi: 0 })).getUTCDate();

function parseLocal(local: string): Parts {
  const match = LOCAL_RE.exec(local);
  if (!match) throw new RangeError(`invalid local time: ${local}`);
  const [y, m, d, h, mi] = match.slice(1).map(Number) as [number, number, number, number, number];
  if (m < 1 || m > 12 || d < 1 || d > daysInMonth(y, m) || h > 23 || mi > 59) throw new RangeError(`invalid local time: ${local}`);
  return { y, m, d, h, mi };
}

const pad = (n: number, w = 2) => String(n).padStart(w, '0');
const formatLocal = ({ y, m, d, h, mi }: Parts) => `${pad(y, 4)}-${pad(m)}-${pad(d)}T${pad(h)}:${pad(mi)}`;

function partsToEpoch(p: Parts, timeZone: string): number {
  const wall = wallMs(p);
  // The offsets on both sides of any transition near this wall time.
  const before = offsetAt(wall - DAY, timeZone);
  const after = offsetAt(wall + DAY, timeZone);
  const valid = [wall - before, wall - after].filter((t) => wallMs(partsAt(t, timeZone)) === wall);
  // Overlap (fall back): two valid instants, take the earlier one.
  if (valid.length > 0) return Math.min(...valid);
  // Gap (spring forward): the transition instant, i.e. the first valid minute after the gap.
  let lo = wall - Math.max(before, after);
  let hi = wall - Math.min(before, after);
  while (hi - lo > MIN) {
    const mid = lo + Math.floor((hi - lo) / 2 / MIN) * MIN;
    if (offsetAt(mid, timeZone) === before) lo = mid;
    else hi = mid;
  }
  return hi;
}

/** Wall-clock local time in `timeZone` → epoch ms. Throws RangeError on a malformed time or an unknown zone. */
export function localToEpoch(local: string, timeZone: string): number {
  return partsToEpoch(parseLocal(local), timeZone);
}

export function epochToLocal(ms: number, timeZone: string): string {
  return formatLocal(partsAt(ms, timeZone));
}

// --- Recurrence --------------------------------------------------------------

const dayNumber = (p: Pick<Parts, 'y' | 'm' | 'd'>) => Math.floor(wallMs({ ...p, h: 0, mi: 0 }) / DAY);
function fromDayNumber(n: number): Pick<Parts, 'y' | 'm' | 'd'> {
  const t = new Date(n * DAY);
  return { y: t.getUTCFullYear(), m: t.getUTCMonth() + 1, d: t.getUTCDate() };
}
/** 0 = Monday. */
const weekdayIndex = (n: number) => (((n + 3) % 7) + 7) % 7;

/** Occurrence dates (day numbers) of period k: monthly/yearly days past the month end clamp to its last day. */
function periodDays(r: Recurrence, a: Parts, k: number): number[] {
  const step = k * r.interval;
  switch (r.freq) {
    case 'daily':
      return [dayNumber(a) + step];
    case 'weekly': {
      const start = dayNumber(a);
      const monday = start - weekdayIndex(start) + 7 * step;
      return WEEKDAYS.map((w, i) => (r.byWeekday!.includes(w) ? monday + i : null)).filter(
        (n): n is number => n !== null && n >= start,
      );
    }
    case 'monthly':
    case 'yearly': {
      const months = a.y * 12 + (a.m - 1) + (r.freq === 'monthly' ? step : step * 12);
      const y = Math.floor(months / 12);
      const m = (months % 12) + 1;
      return [dayNumber({ y, m, d: Math.min(a.d, daysInMonth(y, m)) })];
    }
  }
}

/** Index of a period that ends at least one full period before day `n` (so it is safely in the past). */
function periodBefore(r: Recurrence, a: Parts, n: number): number {
  const start = dayNumber(a);
  const t = fromDayNumber(n);
  const elapsed = {
    daily: n - start,
    weekly: (n - weekdayIndex(n) - (start - weekdayIndex(start))) / 7,
    monthly: (t.y - a.y) * 12 + (t.m - a.m),
    yearly: t.y - a.y,
  }[r.freq];
  return Math.max(0, Math.floor(elapsed / r.interval) - 2);
}

/** Occurrence instants in order, starting at the period that lies safely before `fromMs` (or `until`, if earlier). */
function* occurrences(r: Recurrence, anchorLocal: string, fromMs: number, timeZone: string): Generator<number> {
  // A recurrence that skips the protocol schema (interval 0, weekly without weekdays) would loop forever.
  if (!Number.isInteger(r.interval) || r.interval < 1 || (r.freq === 'weekly' && !r.byWeekday?.length)) {
    throw new RangeError('invalid recurrence');
  }
  const a = parseLocal(anchorLocal);
  const from = Math.min(fromMs, r.until ?? fromMs);
  for (let k = periodBefore(r, a, dayNumber(partsAt(from, timeZone))); ; k++) {
    for (const n of periodDays(r, a, k)) {
      const ms = partsToEpoch({ ...fromDayNumber(n), h: a.h, mi: a.mi }, timeZone);
      if (r.until !== undefined && ms > r.until) return;
      yield ms;
    }
  }
}

/** Smallest occurrence strictly after `afterMs`, on wall-clock time in `timeZone`; null once past `until`. */
export function nextOccurrence(r: Recurrence, anchorLocal: string, afterMs: number, timeZone: string): number | null {
  for (const ms of occurrences(r, anchorLocal, afterMs, timeZone)) if (ms > afterMs) return ms;
  return null;
}

/** Latest occurrence at or before `atMs` (missed occurrences collapse to this one); null before the anchor. */
export function latestOccurrenceAtOrBefore(r: Recurrence, anchorLocal: string, atMs: number, timeZone: string): number | null {
  let latest: number | null = null;
  for (const ms of occurrences(r, anchorLocal, atMs, timeZone)) {
    if (ms > atMs) break;
    latest = ms;
  }
  return latest;
}

// --- Parsing -----------------------------------------------------------------

export type ParseWhenResult = { ok: true; ms: number; local: string } | { ok: false; code: 'past' | 'too_far' | 'invalid' };

const PAST_GRACE_MS = 60_000;
const MAX_YEARS_AHEAD = 5;

export function parseWhen(input: { at: string }, now: Date, timeZone: string): ParseWhenResult {
  let ms: number;
  try {
    ms = localToEpoch(input.at, timeZone);
  } catch {
    return { ok: false, code: 'invalid' };
  }
  if (ms < now.getTime() - PAST_GRACE_MS) return { ok: false, code: 'past' };
  const limit = new Date(now);
  limit.setUTCFullYear(limit.getUTCFullYear() + MAX_YEARS_AHEAD);
  if (ms > limit.getTime()) return { ok: false, code: 'too_far' };
  return { ok: true, ms, local: epochToLocal(ms, timeZone) };
}

/**
 * Makes `tz` (in its canonical spelling) the process zone (`system.timezone`); false, and nothing changes, for a zone Intl does not know
 * (Node would silently fall back to UTC). Assigning `process.env.TZ` resets V8's zone cache.
 */
export function adoptTimeZone(tz: string): boolean {
  let canonical: string;
  try {
    canonical = formatter(tz).resolvedOptions().timeZone;
  } catch {
    return false;
  }
  process.env.TZ = canonical;
  return true;
}
