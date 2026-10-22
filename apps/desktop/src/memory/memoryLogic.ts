import type { EpisodeRecord, FactRecord, MemoryPressure, MemoryUpdateParams } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt, formatBytes } from '../i18n/format';

const t = fr.memory;

/** `YYYY-MM-DD` of `ms` in `timeZone`. */
function dayKey(ms: number, timeZone: string): string {
  return new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(ms);
}

const dayBefore = (day: string): string => new Date(Date.parse(`${day}T12:00:00Z`) - 86_400_000).toISOString().slice(0, 10);

function dayLabel(day: string, today: string): string {
  if (day === today) return t.today;
  if (day === dayBefore(today)) return t.yesterday;
  const sameYear = day.slice(0, 4) === today.slice(0, 4);
  return new Intl.DateTimeFormat('fr-FR', {
    timeZone: 'UTC',
    weekday: 'long',
    day: 'numeric',
    month: 'long',
    ...(sameYear ? {} : { year: 'numeric' }),
  }).format(Date.parse(`${day}T12:00:00Z`));
}

/** « Aujourd’hui », « Hier », « mardi 13 octobre » for the local day holding `ms`. */
export function dayHeading(ms: number, timeZone: string, now: number = Date.now()): string {
  return dayLabel(dayKey(ms, timeZone), dayKey(now, timeZone));
}

/** Rows (episodes, journal entries) by local day, newest day and newest row first. */
export function groupByDay<T extends { ts: number }>(
  episodes: T[],
  timeZone: string,
  now: number = Date.now(),
): { day: string; label: string; items: T[] }[] {
  const today = dayKey(now, timeZone);
  const byDay = new Map<string, T[]>();
  for (const e of [...episodes].sort((a, b) => b.ts - a.ts)) {
    const day = dayKey(e.ts, timeZone);
    byDay.set(day, [...(byDay.get(day) ?? []), e]);
  }
  return [...byDay.entries()]
    .sort(([a], [b]) => (a < b ? 1 : -1))
    .map(([day, items]) => ({ day, label: dayLabel(day, today), items }));
}

const month = (ms: number, timeZone: string) => new Intl.DateTimeFormat('fr-FR', { timeZone, month: 'long', year: 'numeric' }).format(ms);

/** « depuis mars 2026 », « de janvier 2025 à mars 2026 », « jusqu’en mars 2026 », or « » when unknown. */
export function validityLabel(f: Pick<FactRecord, 'validFrom' | 'validTo'>, timeZone?: string): string {
  const tz = timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
  if (f.validFrom !== null && f.validTo !== null) return fmt(t.validity.between, { from: month(f.validFrom, tz), to: month(f.validTo, tz) });
  if (f.validFrom !== null) return fmt(t.validity.since, { from: month(f.validFrom, tz) });
  if (f.validTo !== null) return fmt(t.validity.until, { to: month(f.validTo, tz) });
  return '';
}

export function confidenceLabel(c: number): 'sûr' | 'probable' | 'incertain' {
  if (c >= 0.8) return 'sûr';
  if (c >= 0.5) return 'probable';
  return 'incertain';
}

export interface FactForm {
  statement: string;
  validFrom: number | null;
  validTo: number | null;
}

/** Only the fields the owner changed; `null` when nothing (valid) changed. */
export function factPatch(before: FactRecord, form: FactForm): MemoryUpdateParams | null {
  const patch: { statement?: string; validFrom?: number | null; validTo?: number | null } = {};
  const statement = form.statement.trim();
  if (statement && statement.length <= 300 && statement !== before.statement) patch.statement = statement;
  if (form.validFrom !== before.validFrom) patch.validFrom = form.validFrom;
  if (form.validTo !== before.validTo) patch.validTo = form.validTo;
  return Object.keys(patch).length ? { kind: 'fact', id: before.id, patch } : null;
}

export interface ForgetCounts {
  episodes?: number;
  facts?: number;
  entities?: number;
  summaries?: number;
  activityDays?: number;
}

/** « Supprimer définitivement 2 faits et 1 résumé ? Cette action est irréversible. » */
export function forgetConfirmText(counts: ForgetCounts): string {
  const c = t.confirm;
  const parts = (['episodes', 'facts', 'entities', 'summaries', 'activityDays'] as const)
    .filter((k) => (counts[k] ?? 0) > 0)
    .map((k) => {
      const n = counts[k]!;
      return fmt(c[k][n > 1 ? 1 : 0]!, { n });
    });
  const list = parts.length > 1 ? `${parts.slice(0, -1).join(', ')} ${c.and} ${parts.at(-1)}` : (parts[0] ?? '');
  return `${c.prefix}${list ? ` ${list}` : ''} ? ${c.suffix}`;
}

// Bidi overrides/isolates and marks, zero-width and other invisible characters (soft hyphen, Hangul fillers,
// interlinear annotations, tag characters used for ASCII smuggling), and control characters except tab and line feed.
const INVISIBLE =
  /[\u0000-\u0008\u000B-\u001F\u007F-\u009F\u00AD\u034F\u061C\u115F\u1160\u180E\u200B-\u200F\u202A-\u202E\u2060-\u2069\u3164\uFEFF\uFFA0\uFFF9-\uFFFB\u{E0000}-\u{E007F}]/gu;

/** Memory text as shown: plain text only (rendered as a text node), without characters that reorder or hide it. */
export const plain = (s: string): string => s.replace(INVISIBLE, '');

/** Bytes gained over the last `days` days (`null`: not enough history). */
export function storageGrowth(history: { day: string; bytes: number }[], days: number, today: string): number | null {
  if (history.length < 2) return null;
  const last = history.at(-1)!;
  const cutoff = new Date(Date.parse(`${today}T12:00:00Z`) - days * 86_400_000).toISOString().slice(0, 10);
  const before = history.filter((h) => h.day <= cutoff).at(-1) ?? history[0]!;
  return before === last ? null : last.bytes - before.bytes;
}

/** Whole number typed in a field, within `[min, max]`; `null` otherwise. */
export function parseIntIn(text: string, min: number, max: number): number | null {
  const s = text.trim();
  if (!/^\d+$/.test(s)) return null;
  const n = Number(s);
  return n >= min && n <= max ? n : null;
}

const pad = (n: number) => String(n).padStart(2, '0');

/** `<input type="date">` value of a local-time instant. */
export function dateInputValue(ms: number | null): string {
  if (ms === null) return '';
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** Local midnight of an `<input type="date">` value; `null` when empty or invalid. */
export function parseDateInput(value: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!m) return null;
  const [y, mo, d] = [Number(m[1]), Number(m[2]) - 1, Number(m[3])];
  const date = new Date(y, mo, d);
  return date.getMonth() === mo && date.getDate() === d ? date.getTime() : null;
}

/** The last `n` local days, today first: `[from, to)` in ms (DST-safe). */
export function localDayRanges(now: Date, n: number): { day: string; from: number; to: number }[] {
  return Array.from({ length: n }, (_, i) => {
    const from = new Date(now.getFullYear(), now.getMonth(), now.getDate() - i);
    const to = new Date(now.getFullYear(), now.getMonth(), now.getDate() - i + 1);
    return { day: dateInputValue(from.getTime()), from: from.getTime(), to: to.getTime() };
  });
}

/** What the owner reads about storage pressure (numbers from the brain, text from i18n). */
export function pressureLines(p: MemoryPressure): string[] {
  const s = t.pressure;
  const state = { critical: s.critical, condensing: s.condensing, stalled: s.stalled, relieved: s.relieved }[p.state];
  if (p.state === 'relieved' || p.reason === null) return [state];
  const reason =
    p.reason === 'disk'
      ? fmt(s.disk, { free: formatBytes(p.freeDiskBytes) })
      : fmt(s.database, { db: formatBytes(p.dbBytes), max: p.maxDbBytes === null ? '—' : formatBytes(p.maxDbBytes) });
  return [reason, state];
}

/** Minutes as « 2 h 05 » / « 12 min ». */
export function formatMinutes(min: number): string {
  if (min < 60) return `${min} min`;
  return `${Math.floor(min / 60)} h ${pad(min % 60)}`;
}

/** « 21 octobre » for a `YYYY-MM-DD` day; « date inconnue » when malformed (never throws). */
export function periodDay(day: string): string {
  const ms = /^\d{4}-\d{2}-\d{2}$/.test(day) ? Date.parse(`${day}T12:00:00Z`) : NaN;
  if (Number.isNaN(ms)) return t.unknownDate;
  return new Intl.DateTimeFormat('fr-FR', { timeZone: 'UTC', day: 'numeric', month: 'long' }).format(ms);
}

/**
 * A key in the delete confirmation: Escape cancels; Enter never confirms (`block` on « Supprimer »). Space on a
 * focused « Supprimer » does confirm, so keyboard-only owners can still delete; focus starts on « Annuler ».
 */
export function confirmDialogKey(key: string, onDelete: boolean): 'cancel' | 'block' | null {
  if (key === 'Escape') return 'cancel';
  if (key === 'Enter' && onDelete) return 'block';
  return null;
}

/** Window-side mirror of the core's idle relock: `touch` after each successful memory command. */
export function createRelockTimer(ms: number, onLock: () => void): { touch: () => void; stop: () => void } {
  let id: ReturnType<typeof setTimeout> | undefined;
  return {
    touch: () => {
      clearTimeout(id);
      id = setTimeout(onLock, ms);
    },
    stop: () => clearTimeout(id),
  };
}
