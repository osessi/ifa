/**
 * French and English time phrases (« mardi », « la semaine dernière », "last month"…) turned into
 * half-open `[from, to)` epoch-ms ranges in the user's time zone. Days are civil days counted from
 * 1970-01-01; local midnights come from `Intl.DateTimeFormat`, so DST days are 23 or 25 hours long.
 */

export interface WhenRange {
  from: number;
  to: number;
}

const DAY = 86_400_000;
const HOUR = 3_600_000;

const formats = new Map<string, Intl.DateTimeFormat>();
function format(timeZone: string): Intl.DateTimeFormat {
  let f = formats.get(timeZone);
  if (!f) {
    const options: Intl.DateTimeFormatOptions = {
      hourCycle: 'h23',
      year: 'numeric',
      month: 'numeric',
      day: 'numeric',
      hour: 'numeric',
      minute: 'numeric',
      second: 'numeric',
    };
    try {
      f = new Intl.DateTimeFormat('en-US', { ...options, timeZone });
    } catch {
      f = new Intl.DateTimeFormat('en-US', { ...options, timeZone: 'UTC' }); // unknown zone: UTC rather than a throw
    }
    formats.set(timeZone, f);
  }
  return f;
}

/** Wall-clock fields of instant `t` in `timeZone`. */
function wall(t: number, timeZone: string) {
  const p: Record<string, number> = {};
  for (const { type, value } of format(timeZone).formatToParts(t)) p[type] = Number(value);
  return { y: p.year!, m: p.month!, d: p.day!, h: p.hour!, mi: p.minute!, s: p.second! };
}

/** Offset of `timeZone` from UTC at instant `t`, in ms. */
function offset(t: number, timeZone: string): number {
  const w = wall(t, timeZone);
  return Date.UTC(w.y, w.m - 1, w.d, w.h, w.mi, w.s) - Math.floor(t / 1000) * 1000;
}

/** Epoch ms of hour `h` (0–24) of civil day `days` in `timeZone`. */
function local(days: number, h: number, timeZone: string): number {
  const guess = days * DAY + h * HOUR;
  const o = offset(guess, timeZone);
  const o2 = offset(guess - o, timeZone);
  return guess - o2;
}

const civil = (y: number, m: number, d: number) => Date.UTC(y, m - 1, d) / DAY;
const isDate = (y: number, m: number, d: number) => {
  const t = new Date(Date.UTC(y, m - 1, d));
  return m >= 1 && m <= 12 && t.getUTCFullYear() === y && t.getUTCMonth() === m - 1 && t.getUTCDate() === d;
};
/** Epoch ms of the local midnight starting civil date y-m-d in `timeZone`; `null` if the date does not exist. */
export const localDayStart = (y: number, m: number, d: number, timeZone: string): number | null =>
  isDate(y, m, d) ? local(civil(y, m, d), 0, timeZone) : null;
/** Epoch ms of local wall time y-m-d at `minutes` past midnight in `timeZone` (DST-safe); `null` if the date does not exist. */
export function localDateTime(y: number, m: number, d: number, minutes: number, timeZone: string): number | null {
  if (!isDate(y, m, d)) return null;
  const guess = civil(y, m, d) * DAY + minutes * 60_000;
  return guess - offset(guess - offset(guess, timeZone), timeZone);
}
/** 0 = Monday … 6 = Sunday (1970-01-01 was a Thursday). */
const weekday = (days: number) => (((days + 3) % 7) + 7) % 7;

interface Ctx {
  now: number;
  today: number;
  y: number;
  m: number;
  tz: string;
}

const at = (c: Ctx, days: number, h = 0) => local(days, h, c.tz);
const span = (c: Ctx, a: number, b: number, ha = 0, hb = 0): WhenRange => ({ from: at(c, a, ha), to: at(c, b, hb) });
const dayOf = (c: Ctx, d: number) => span(c, d, d + 1);
const weekOf = (c: Ctx, d: number) => span(c, d - weekday(d), d - weekday(d) + 7);
const monthOf = (c: Ctx, y: number, m: number) => span(c, civil(y, m, 1), civil(y, m + 1, 1));
const yearOf = (c: Ctx, y: number) => span(c, civil(y, 1, 1), civil(y + 1, 1, 1));
/** The most recent past occurrence of weekday `wd`, never today. */
const pastWeekday = (c: Ctx, wd: number) => c.today - ((weekday(c.today) - wd + 7) % 7 || 7);
/** A past day, or null when the date does not exist or lies in the future (no future memories). */
const pastDay = (c: Ctx, y: number, m: number, d: number) =>
  isDate(y, m, d) && civil(y, m, d) <= c.today ? dayOf(c, civil(y, m, d)) : null;
/** The most recent past `d`/`m` (this year if already reached). */
function recentDay(c: Ctx, m: number, d: number): WhenRange | null {
  for (let y = c.y; y > c.y - 8; y--) {
    const r = pastDay(c, y, m, d);
    if (r) return r;
  }
  return null;
}

const NUMBERS: Record<string, number> = {
  un: 1, une: 1, a: 1, an: 1, one: 1, deux: 2, two: 2, trois: 3, three: 3, quatre: 4, four: 4,
  cinq: 5, five: 5, six: 6, sept: 7, seven: 7, huit: 8, eight: 8, neuf: 9, nine: 9, dix: 10, ten: 10,
};
const WEEKDAYS = [
  ['lundi', 'monday'], ['mardi', 'tuesday'], ['mercredi', 'wednesday'], ['jeudi', 'thursday'],
  ['vendredi', 'friday'], ['samedi', 'saturday'], ['dimanche', 'sunday'],
];
const MONTHS = [
  ['janvier', 'january'], ['fevrier', 'february'], ['mars', 'march'], ['avril', 'april'], ['mai', 'may'],
  ['juin', 'june'], ['juillet', 'july'], ['aout', 'august'], ['septembre', 'september'],
  ['octobre', 'october'], ['novembre', 'november'], ['decembre', 'december'],
];
const index = (table: string[][]) => new Map(table.flatMap((names, i) => names.map((n) => [n, i] as const)));
const WD_INDEX = index(WEEKDAYS);
const MONTH_INDEX = index(MONTHS);
const num = (s: string) => NUMBERS[s] ?? Number(s);

const NUM = `(\\d{1,3}|${Object.keys(NUMBERS).join('|')})`;
const WD = `(${WEEKDAYS.flat().join('|')})`;
const MON = `(${MONTHS.flat().join('|')})`;
const PART = '(matin|apres[- ]midi|soir|morning|afternoon|evening)';
const PART_HOURS: Record<string, [number, number]> = {
  matin: [6, 12], morning: [6, 12], 'apres-midi': [12, 18], 'apres midi': [12, 18], afternoon: [12, 18],
  soir: [18, 24], evening: [18, 24],
};

type Rule = [RegExp, (m: string[], c: Ctx) => WhenRange | null];
// Never right after « saint » / « st » (« la Saint-Martin », "St. Monday" are names, not dates).
const rule = (src: string, fn: Rule[1]): Rule => [
  new RegExp(`(?<![\\p{L}\\p{N}])(?<!(?:^|[^\\p{L}\\p{N}])(?:saint|st\\.?)[- ])${src}(?![\\p{L}\\p{N}])`, 'u'),
  fn,
];
/** Weekdays inside fixed expressions (« mardi gras », « vendredi saint », "black friday") are not dates. */
const NOT_BEFORE_WD = '(?<!(?:black|good|cyber|holy)[- ])';
const NOT_AFTER_WD = '(?![- ](?:gras|saint|de paques|de pentecote))';

function ago(c: Ctx, n: number, unit: string): WhenRange {
  if (/^(jour|day)/.test(unit)) return dayOf(c, c.today - n);
  if (/^(semaine|week)/.test(unit)) return weekOf(c, c.today - 7 * n);
  if (/^(mois|month)/.test(unit)) return monthOf(c, c.y, c.m - n);
  return yearOf(c, c.y - n);
}

// The phrase that starts earliest in the text wins; on the same start, the earlier rule (longer phrases first).
const RULES: Rule[] = [
  rule('(\\d{4})-(\\d{2})-(\\d{2})', (m, c) => pastDay(c, +m[1]!, +m[2]!, +m[3]!)),
  rule('(\\d{1,2})/(\\d{1,2})/(\\d{4})', (m, c) => pastDay(c, +m[3]!, +m[2]!, +m[1]!)),
  rule(`le (\\d{1,2})(?:er)? ${MON}(?: (\\d{4}))?`, (m, c) => {
    const month = MONTH_INDEX.get(m[2]!)! + 1;
    return m[3] ? pastDay(c, +m[3], month, +m[1]!) : recentDay(c, month, +m[1]!);
  }),
  rule(`(?:on )?${MON} (\\d{1,2})(?:st|nd|rd|th)?(?:,? (\\d{4}))?`, (m, c) => {
    const month = MONTH_INDEX.get(m[1]!)! + 1;
    return m[3] ? pastDay(c, +m[3], month, +m[2]!) : recentDay(c, month, +m[2]!);
  }),
  rule(`(?:en|in) ${MON}(?: (\\d{4}))?`, (m, c) => {
    const month = MONTH_INDEX.get(m[1]!)! + 1;
    const y = m[2] ? +m[2] : month <= c.m ? c.y : c.y - 1;
    return y < c.y || (y === c.y && month <= c.m) ? monthOf(c, y, month) : null;
  }),
  rule('(?:en|in) (\\d{4})', (m, c) => (+m[1]! <= c.y ? yearOf(c, +m[1]!) : null)),
  rule(`(?:depuis|since) ${WD}`, (m, c) => ({ from: at(c, pastWeekday(c, WD_INDEX.get(m[1]!)!)), to: c.now })),
  rule(`(?:${WD} prochain|next ${WD})`, () => null),
  rule(`${NOT_BEFORE_WD}(?:last )?${WD}${NOT_AFTER_WD}(?: dernier)?`, (m, c) => dayOf(c, pastWeekday(c, WD_INDEX.get(m[1]!)!))),
  rule(`il y a ${NUM} (jours?|semaines?|mois|ans?|annees?)`, (m, c) => ago(c, num(m[1]!), m[2]!)),
  rule(`${NUM} (days?|weeks?|months?|years?) ago`, (m, c) => ago(c, num(m[1]!), m[2]!)),
  rule('(?:avant[- ]hier|the day before yesterday)', (_, c) => dayOf(c, c.today - 2)),
  rule(`(?:hier|yesterday) ${PART}`, (m, c) => span(c, c.today - 1, c.today - 1, ...PART_HOURS[m[1]!]!)),
  rule(`(?:ce|cet|this) ${PART}`, (m, c) => span(c, c.today, c.today, ...PART_HOURS[m[1]!]!)),
  rule('(?:cette nuit|last night)', (_, c) => span(c, c.today - 1, c.today, 22, 6)),
  rule("(?:aujourd'?hui|today)", (_, c) => dayOf(c, c.today)),
  rule('(?:hier|yesterday)', (_, c) => dayOf(c, c.today - 1)),
  rule('(?:cette semaine|this week)', (_, c) => weekOf(c, c.today)),
  rule('(?:(?:la )?semaine (?:derniere|passee)|last week)', (_, c) => weekOf(c, c.today - 7)),
  rule('(?:ce mois(?:[- ]ci)?|this month)', (_, c) => monthOf(c, c.y, c.m)),
  rule('(?:(?:le )?mois (?:dernier|passe)|last month)', (_, c) => monthOf(c, c.y, c.m - 1)),
  rule('(?:cette annee|this year)', (_, c) => yearOf(c, c.y)),
  rule("(?:l'?annee (?:derniere|passee)|last year)", (_, c) => yearOf(c, c.y - 1)),
];

const MAX_INPUT = 2000;

/**
 * Lowercase, accents and curly apostrophes removed, whitespace runs collapsed to one space;
 * `origin[i]` is the index in `text` of folded unit `i`, so matches map back to the original.
 */
function fold(text: string): { folded: string; origin: number[] } {
  let folded = '';
  const origin: number[] = [];
  let i = 0;
  for (const ch of text.slice(0, MAX_INPUT)) {
    if (/\s/u.test(ch)) {
      if (!folded.endsWith(' ')) {
        folded += ' ';
        origin.push(i);
      }
    } else {
      const f = ch.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase().replace(/[’‘]/g, "'");
      folded += f.length === ch.length ? f : ch;
      for (let k = 0; k < ch.length; k++) origin.push(i + k);
    }
    i += ch.length;
  }
  return { folded, origin };
}

function find(text: string, now: Date, timeZone: string) {
  const { folded, origin } = fold(text);
  let best: { m: RegExpExecArray; fn: Rule[1] } | null = null;
  for (const [re, fn] of RULES) {
    const m = re.exec(folded);
    if (m && (!best || m.index < best.m.index)) best = { m, fn };
  }
  if (!best) return null;
  const t = now.getTime();
  const w = wall(t, timeZone);
  const c: Ctx = { now: t, today: civil(w.y, w.m, w.d), y: w.y, m: w.m, tz: timeZone };
  const { m, fn } = best;
  return { start: origin[m.index]!, end: origin[m.index + m[0].length - 1]! + 1, range: fn(m, c) };
}

/** The first time phrase in `text` as a `[from, to)` range, or null (none, or a future one like « mardi prochain »). */
export function resolveWhen(text: string, now: Date, timeZone: string): (WhenRange & { matched: string }) | null {
  const hit = find(text, now, timeZone);
  return hit?.range ? { ...hit.range, matched: text.slice(hit.start, hit.end) } : null;
}

/** The query with its time phrase removed, and that phrase's range; the query is unchanged when nothing resolves. */
export function splitWhen(query: string, now: Date, timeZone: string): { rest: string; range: WhenRange | null } {
  const hit = find(query, now, timeZone);
  if (!hit?.range) return { rest: query, range: null };
  const rest = `${query.slice(0, hit.start)} ${query.slice(hit.end)}`.replace(/\s+/g, ' ').trim();
  return { rest, range: hit.range };
}
