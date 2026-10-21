/** A time read from a list row: an exact minute, or only a day (its local midnight). */
export interface ListTime {
  at: number;
  precision: 'minute' | 'day';
}

/** A list time up to this far ahead of `now` is clock skew (read as now); further ahead it is yesterday's. */
const SKEW_MS = 5 * 60_000;

const MONTHS: Record<string, number> = {
  janv: 1, janvier: 1, jan: 1, january: 1,
  fevr: 2, fevrier: 2, fev: 2, feb: 2, february: 2,
  mars: 3, mar: 3, march: 3,
  avr: 4, avril: 4, apr: 4, april: 4,
  mai: 5, may: 5,
  juin: 6, jun: 6, june: 6,
  juil: 7, juillet: 7, jul: 7, july: 7,
  aout: 8, aug: 8, august: 8,
  sept: 9, septembre: 9, sep: 9, september: 9,
  oct: 10, octobre: 10, october: 10,
  nov: 11, novembre: 11, november: 11,
  dec: 12, decembre: 12, december: 12,
};
/** 0 = Sunday, as `Date.getUTCDay`. */
const WEEKDAYS: Record<string, number> = {
  dimanche: 0, dim: 0, sunday: 0, sun: 0,
  lundi: 1, lun: 1, monday: 1, mon: 1,
  mardi: 2, mar: 2, tuesday: 2, tue: 2, tues: 2,
  mercredi: 3, mer: 3, wednesday: 3, wed: 3,
  jeudi: 4, jeu: 4, thursday: 4, thu: 4, thurs: 4,
  vendredi: 5, ven: 5, friday: 5, fri: 5,
  samedi: 6, sam: 6, saturday: 6, sat: 6,
};
const YESTERDAY = new Set(['hier', 'yesterday']);

const formatters = new Map<string, Intl.DateTimeFormat>();
/** Wall clock of `t` in `timeZone`. */
function wall(t: number, timeZone: string) {
  let f = formatters.get(timeZone);
  if (!f) {
    f = new Intl.DateTimeFormat('en-US', { timeZone, hourCycle: 'h23', year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric' });
    formatters.set(timeZone, f);
  }
  const p = Object.fromEntries(f.formatToParts(t).map((x) => [x.type, Number(x.value)]));
  return { y: p.year!, m: p.month!, d: p.day!, h: p.hour!, mi: p.minute! };
}

/** The instant of a wall-clock time in `timeZone` (two passes, so DST days land right). */
function zoned(y: number, m: number, d: number, h: number, mi: number, timeZone: string): number {
  const guess = Date.UTC(y, m - 1, d, h, mi);
  const offset = (t: number) => {
    const w = wall(t, timeZone);
    return Date.UTC(w.y, w.m - 1, w.d, w.h, w.mi) - Math.floor(t / 60_000) * 60_000;
  };
  const first = guess - offset(guess);
  return guess - offset(first);
}

/** First instant of a calendar day: a zone that changes clock at midnight has no 00:00 that day, it starts at 01:00. */
function midnight(y: number, m: number, d: number, timeZone: string): number {
  const at = zoned(y, m, d, 0, 0, timeZone);
  return dayKey(at, timeZone) === y * 10_000 + m * 100 + d ? at : zoned(y, m, d, 1, 0, timeZone);
}

/** Calendar date `days` before (y, m, d), as UTC parts. */
function shift(y: number, m: number, d: number, days: number) {
  const t = new Date(Date.UTC(y, m - 1, d - days));
  return { y: t.getUTCFullYear(), m: t.getUTCMonth() + 1, d: t.getUTCDate() };
}

const validDate = (y: number, m: number, d: number) => {
  const t = new Date(Date.UTC(y, m - 1, d));
  return t.getUTCFullYear() === y && t.getUTCMonth() === m - 1 && t.getUTCDate() === d;
};

const fold = (s: string) =>
  s
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .replace(/[\s  ]+/g, ' ')
    .trim();

/**
 * The time a list row shows (Gmail, WhatsApp, agenda), in French or English: `10:42`, `10 h 42`,
 * `10:42 AM`, `Hier`/`Yesterday`, a weekday (the latest past one), `21 oct.`/`Oct 21`,
 * `21/10/2026`, `21/10/26`, `2026-10-21`. Anything else is `null`. Never after `now`.
 */
export function parseListTime(text: string, now: Date, timeZone: string): ListTime | null {
  const s = fold(text);
  const nowMs = now.getTime();
  const today = wall(nowMs, timeZone);
  const day = (p: { y: number; m: number; d: number }): ListTime | null => {
    const at = midnight(p.y, p.m, p.d, timeZone);
    return at <= nowMs ? { at, precision: 'day' } : null;
  };

  let m = /^(\d{1,2}) ?(?::|h) ?(\d{2})(?: ?([ap])\.?m\.?)?$/.exec(s);
  if (m) {
    let h = Number(m[1]);
    const mi = Number(m[2]);
    if (mi > 59) return null;
    if (m[3]) {
      if (h < 1 || h > 12) return null;
      h = (h % 12) + (m[3] === 'p' ? 12 : 0);
    } else if (h > 23) return null;
    let at = zoned(today.y, today.m, today.d, h, mi, timeZone);
    if (at > nowMs + SKEW_MS) {
      const y = shift(today.y, today.m, today.d, 1);
      at = zoned(y.y, y.m, y.d, h, mi, timeZone);
    }
    return { at: Math.min(at, nowMs), precision: 'minute' };
  }

  if (YESTERDAY.has(s)) return day(shift(today.y, today.m, today.d, 1));

  const weekday = WEEKDAYS[s.replace(/\.$/, '')];
  if (weekday !== undefined) {
    const todayDow = new Date(Date.UTC(today.y, today.m - 1, today.d)).getUTCDay();
    return day(shift(today.y, today.m, today.d, (todayDow - weekday + 7) % 7 || 7));
  }

  const dm = /^(\d{1,2}) ([a-z]+)\.?$/.exec(s);
  const md = /^([a-z]+)\.? (\d{1,2})$/.exec(s);
  const dayMonth = dm ? { d: Number(dm[1]), name: dm[2]! } : md ? { d: Number(md[2]), name: md[1]! } : null;
  if (dayMonth) {
    const month = MONTHS[dayMonth.name];
    if (!month) return null;
    for (const y of [today.y, today.y - 1]) {
      if (!validDate(y, month, dayMonth.d)) continue;
      const r = day({ y, m: month, d: dayMonth.d });
      if (r) return r;
    }
    return null;
  }

  m = /^(\d{1,2})\/(\d{1,2})\/(\d{2}|\d{4})$/.exec(s);
  if (m) {
    let [a, b] = [Number(m[1]), Number(m[2])];
    // Day first (French), unless only month first can be valid (US English).
    if (b > 12 && a <= 12) [a, b] = [b, a];
    const y = m[3]!.length === 2 ? 2000 + Number(m[3]) : Number(m[3]);
    return validDate(y, b, a) ? day({ y, m: b, d: a }) : null;
  }

  m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s);
  if (m) {
    const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])];
    return validDate(y, mo, d) ? day({ y, m: mo, d }) : null;
  }
  return null;
}

/** Calendar day of `t` in `timeZone`, as a sortable number (YYYYMMDD). */
export function dayKey(t: number, timeZone: string): number {
  const w = wall(t, timeZone);
  return w.y * 10_000 + w.m * 100 + w.d;
}

/** Local midnight of `t`'s day in `timeZone`. */
export function startOfDay(t: number, timeZone: string): number {
  const w = wall(t, timeZone);
  return midnight(w.y, w.m, w.d, timeZone);
}
