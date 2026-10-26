/** Local days, and the timeline's scale: recent days wide, older ones compressed by age. */

const DAY_MS = 86_400_000;

/** Day keys (`YYYY-MM-DD`) by time zone. */
const formats = new Map<string, Intl.DateTimeFormat>();
function format(timeZone: string): Intl.DateTimeFormat {
  let f = formats.get(timeZone);
  if (!f) {
    f = new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' });
    formats.set(timeZone, f);
  }
  return f;
}

/** Local wall-clock fields of `ms` in `timeZone`. */
function wall(ms: number, timeZone: string): Record<string, number> {
  const out: Record<string, number> = {};
  for (const p of format(timeZone).formatToParts(ms)) if (p.type !== 'literal') out[p.type] = Number(p.value);
  return out;
}

const keyDate = (key: string) => Date.parse(`${key}T00:00:00Z`);

/** Whole local days from `dayKey` to `today` (calendar arithmetic: a DST day still counts as one). */
export const ageOf = (dayKey: string, today: string): number => Math.round((keyDate(today) - keyDate(dayKey)) / DAY_MS);

/** The local day (`YYYY-MM-DD`) of `ms` in `timeZone`. */
export function dayKeyOf(ms: number, timeZone: string): string {
  const w = wall(ms, timeZone);
  return `${String(w.year).padStart(4, '0')}-${String(w.month).padStart(2, '0')}-${String(w.day).padStart(2, '0')}`;
}

/** Offset of `timeZone` from UTC at `ms` (local wall clock minus UTC), whole seconds. */
function offsetAt(ms: number, timeZone: string): number {
  const t = Math.floor(ms / 1000) * 1000;
  const w = wall(t, timeZone);
  return Date.UTC(w.year!, w.month! - 1, w.day!, w.hour!, w.minute!, w.second!) - t;
}

/** Time left until the next local midnight in `timeZone` (the graph's « today » moves then). */
export function msUntilNextMidnight(now: number, timeZone: string): number {
  const tomorrow = keyDate(dayKeyOf(now, timeZone)) + DAY_MS;
  // Local midnight as UTC: the offset taken at a first guess, then at the result (DST changes at night).
  let t = tomorrow - offsetAt(tomorrow, timeZone);
  t = tomorrow - offsetAt(t, timeZone);
  return t - now;
}

/** Compressed arc parameter: one unit per day for 4 weeks, ⅓ to 26 weeks, 1/10 beyond (continuous, increasing). */
export function arcOf(age: number): number {
  if (age <= 28) return age;
  if (age <= 182) return 28 + (age - 28) / 3;
  return 28 + 154 / 3 + (age - 182) / 10;
}

/** Inverse of `arcOf`. */
export function ageOfArc(u: number): number {
  if (u <= 28) return Math.max(0, u);
  if (u <= 28 + 154 / 3) return 28 + 3 * (u - 28);
  return 182 + 10 * (u - 28 - 154 / 3);
}
