import type {
  EntityKind,
  EntityRecord,
  EpisodeRecord,
  FactRecord,
  ForgetTarget,
  MemoryRecord,
  MemoryUpdateParams,
  SummaryRecord,
} from '@ifa/protocol';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import { confidenceLabel, validityLabel, type ForgetCounts } from '../../memory/memoryLogic';
import { TEXT_MAX, displayText } from '../text';

const t = fr.graph;

/** What `memory_get` answers. */
export interface MemoryGetResult {
  record: MemoryRecord;
  facts: FactRecord[];
  episodes: EpisodeRecord[];
  entities: EntityRecord[];
}

export type Badge = 'pinned' | 'localOnly' | 'external';
export interface Moment {
  /** Graph node id (`episode:…`). */
  id: string;
  time: string;
  title: string;
}
export interface Named {
  id: string;
  name: string;
}

const DATE = /^\d{4}-\d{2}-\d{2}$/;
const PEOPLE = new Set<EntityKind>(['person', 'organization']);
const TOP = 5;

const label = (s: string) => displayText(s, TEXT_MAX.label);
const title = (s: string) => displayText(s, TEXT_MAX.title);
const body = (s: string) => displayText(s, TEXT_MAX.body);
const cap = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
const thisYearNow = () => new Date().getFullYear();

const dayFmt = new Intl.DateTimeFormat('fr-FR', { timeZone: 'UTC', weekday: 'long', day: 'numeric', month: 'long' });
const dayYearFmt = new Intl.DateTimeFormat('fr-FR', { timeZone: 'UTC', weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' });
const dayMonthFmt = new Intl.DateTimeFormat('fr-FR', { timeZone: 'UTC', day: 'numeric', month: 'long' });
const monthYearFmt = new Intl.DateTimeFormat('fr-FR', { timeZone: 'UTC', month: 'long', year: 'numeric' });
const keyMs = (key: string) => Date.parse(`${key}T12:00:00Z`);

/** « Mardi 14 octobre » (with the year when it is not `thisYear`). */
export function dayTitle(key: string, thisYear = thisYearNow()): string {
  if (!DATE.test(key)) return t.root;
  return cap((Number(key.slice(0, 4)) === thisYear ? dayFmt : dayYearFmt).format(keyMs(key)));
}

/** « Semaine du 12 octobre ». */
export const weekTitle = (monday: string): string => fmt(t.weekTitle, { day: DATE.test(monday) ? dayMonthFmt.format(keyMs(monday)) : '…' });

/** « Octobre 2026 » for `YYYY-MM`. */
export const monthTitle = (month: string): string =>
  /^\d{4}-\d{2}$/.test(month) ? cap(monthYearFmt.format(Date.parse(`${month}-15T12:00:00Z`))) : t.root;

const timeFmts = new Map<string, Intl.DateTimeFormat>();
function clock(ms: number, timeZone: string): string {
  let f = timeFmts.get(timeZone);
  if (!f) timeFmts.set(timeZone, (f = new Intl.DateTimeFormat('fr-FR', { timeZone, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })));
  return f.format(ms);
}
const keyFmts = new Map<string, Intl.DateTimeFormat>();
function dayKey(ms: number, timeZone: string): string {
  let f = keyFmts.get(timeZone);
  if (!f) keyFmts.set(timeZone, (f = new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' })));
  return f.format(ms);
}

const moments = (episodes: EpisodeRecord[], timeZone: string): Moment[] =>
  [...episodes]
    .sort((a, b) => a.ts - b.ts || (a.id < b.id ? -1 : 1))
    .map((e) => ({ id: `episode:${e.id}`, time: clock(e.ts, timeZone), title: title(e.title) }));

function split(entities: { id: string; name: string; kind: EntityKind }[]): { people: Named[]; topics: Named[] } {
  const people: Named[] = [];
  const topics: Named[] = [];
  for (const e of entities) (PEOPLE.has(e.kind) ? people : topics).push({ id: e.id, name: label(e.name) });
  return { people, topics };
}

const gid = (kind: string, id: string) => (id.startsWith(`${kind}:`) ? id : `${kind}:${id}`);

export interface DayModel {
  title: string;
  summary: string | null;
  moments: Moment[];
  people: Named[];
  topics: Named[];
  /** `activity` in minutes. */
  stats: { conversations: number; newFacts: number; activity: number } | null;
}

/** What happened on a day: its summary (if any), its moments in time order, the people and topics met. */
export function dayModel(
  day: { key: string; summary: SummaryRecord | null; episodes: EpisodeRecord[]; entities: EntityRecord[] },
  timeZone: string,
  thisYear = thisYearNow(),
): DayModel {
  const s = day.summary;
  return {
    title: dayTitle(day.key, thisYear),
    summary: s ? body(s.content) : null,
    moments: moments(day.episodes, timeZone),
    ...split(day.entities.map((e) => ({ id: gid('entity', e.id), name: e.name, kind: e.entityKind }))),
    stats: s ? { conversations: s.stats.conversations, newFacts: s.stats.newFacts, activity: Math.round(s.stats.activity.reduce((n, a) => n + a.minutes, 0)) } : null,
  };
}

export interface PeriodModel {
  title: string;
  /** The week's summary. */
  summary: string | null;
  /** A month's weeks, oldest first. */
  weeks: { id: string; title: string; summary: string }[];
  /** The five most mentioned. */
  people: Named[];
  topics: Named[];
  /** A week's days with content, oldest first (each opens its day). */
  days: { id: string; title: string }[];
}

/** A week (`start` = its Monday) or a month (`start` = `YYYY-MM`). */
export function periodModel(
  period: { kind: 'week' | 'month'; start: string; summary: SummaryRecord | null; weeks: SummaryRecord[] },
  children: { days: { id: string; key: string }[]; entities: { id: string; name: string; kind: EntityKind; mentions: number }[] },
  thisYear = thisYearNow(),
): PeriodModel {
  const ranked = [...children.entities].sort((a, b) => b.mentions - a.mentions || (a.name < b.name ? -1 : 1));
  const { people, topics } = split(ranked);
  return {
    title: period.kind === 'week' ? weekTitle(period.start) : monthTitle(period.start),
    summary: period.summary ? body(period.summary.content) : null,
    weeks: period.weeks
      .filter((w) => w.period === 'week')
      .sort((a, b) => (a.periodStart < b.periodStart ? -1 : 1))
      .map((w) => ({ id: gid('summary', w.id), title: weekTitle(w.periodStart), summary: body(w.content) })),
    people: people.slice(0, TOP),
    topics: topics.slice(0, TOP),
    days: [...children.days].sort((a, b) => (a.key < b.key ? -1 : 1)).map((d) => ({ id: d.id, title: dayTitle(d.key, thisYear) })),
  };
}

export interface FactItem {
  id: string;
  record: FactRecord;
  statement: string;
  validity: string;
  confidence: string;
  badges: Badge[];
}
export interface NodeModel {
  title: string;
  kindLabel: string;
  dates: string;
  badges: Badge[];
  body: string | null;
  related: { id: string; label: string; kind: 'entity' | 'episode' | 'summary' }[];
  facts: FactItem[];
  /** An entity's moments by day, newest day first. */
  momentsByDay: { key: string; title: string; moments: Moment[] }[];
}

function badges(r: { pinned?: boolean; localOnly: boolean; tainted?: boolean }): Badge[] {
  const out: Badge[] = [];
  if (r.pinned) out.push('pinned');
  if (r.localOnly) out.push('localOnly');
  if (r.tainted) out.push('external');
  return out;
}

/** One node's inspector: what it is, when, its text, its facts and what it links to. */
export function nodeModel(detail: MemoryGetResult, timeZone: string, thisYear = thisYearNow()): NodeModel {
  const r = detail.record;
  const facts = detail.facts.map((f) => ({
    id: f.id,
    record: f,
    statement: title(f.statement),
    validity: validityLabel(f, timeZone),
    confidence: confidenceLabel(f.confidence),
    badges: badges(f),
  }));
  const at = (ms: number) => `${dayTitle(dayKey(ms, timeZone), thisYear)}, ${clock(ms, timeZone)}`;
  const base = { badges: badges(r), facts, momentsByDay: [] as NodeModel['momentsByDay'] };
  switch (r.kind) {
    case 'episode':
      return {
        ...base,
        title: title(r.title),
        kindLabel: t.sources[r.source],
        dates: at(r.ts),
        body: body(r.content),
        related: detail.entities.map((e) => ({ id: gid('entity', e.id), label: label(e.name), kind: 'entity' })),
      };
    case 'entity': {
      const byDay = new Map<string, EpisodeRecord[]>();
      for (const e of detail.episodes) {
        const k = dayKey(e.ts, timeZone);
        byDay.set(k, [...(byDay.get(k) ?? []), e]);
      }
      return {
        ...base,
        title: title(r.name),
        kindLabel: fr.memory.kinds[r.entityKind],
        dates: fmt(t.seen, { from: dayTitle(dayKey(r.firstSeenAt, timeZone), thisYear), to: dayTitle(dayKey(r.lastSeenAt, timeZone), thisYear) }),
        body: r.aliases.length ? body(fmt(fr.memory.aliases, { aliases: r.aliases.join(', ') })) : null,
        related: detail.entities.filter((e) => e.id !== r.id).map((e) => ({ id: gid('entity', e.id), label: label(e.name), kind: 'entity' })),
        momentsByDay: [...byDay]
          .sort(([a], [b]) => (a < b ? 1 : -1))
          .map(([key, eps]) => ({ key, title: dayTitle(key, thisYear), moments: moments(eps, timeZone) })),
      };
    }
    case 'summary':
      return {
        ...base,
        title: r.period === 'week' ? weekTitle(r.periodStart) : dayTitle(r.periodStart, thisYear),
        kindLabel: t.summaryKinds[r.period],
        dates: '',
        body: body(r.content),
        related: detail.episodes.map((e) => ({ id: gid('episode', e.id), label: title(e.title), kind: 'episode' })),
      };
    case 'fact':
      return {
        ...base,
        title: title(r.statement),
        kindLabel: fr.memory.tabs.facts,
        dates: validityLabel(r, timeZone),
        body: null,
        related: detail.entities.map((e) => ({ id: gid('entity', e.id), label: label(e.name), kind: 'entity' })),
      };
  }
}

export type EditField = 'statement' | 'validity' | 'name' | 'kind' | 'aliases' | 'title' | 'importance';

/** What « Modifier » offers per kind (summaries and month clusters are read-only). */
export function editableFields(kind: string): EditField[] {
  switch (kind) {
    case 'fact':
      return ['statement', 'validity'];
    case 'entity':
      return ['name', 'kind', 'aliases'];
    case 'episode':
      return ['title', 'importance'];
    default:
      return [];
  }
}

const aliasList = (s: string) => [...new Set(s.split(',').map((a) => a.trim()).filter((a) => a.length > 0 && a.length <= 120))].slice(0, 20);

/** Only the entity fields the owner changed; null when nothing (valid) changed. */
export function entityPatch(before: EntityRecord, form: { name: string; kind: EntityKind; aliases: string }): MemoryUpdateParams | null {
  const patch: { name?: string; entityKind?: EntityKind; aliases?: string[] } = {};
  const name = form.name.trim();
  if (name && name.length <= 120 && name !== before.name) patch.name = name;
  if (form.kind !== before.entityKind) patch.entityKind = form.kind;
  const aliases = aliasList(form.aliases);
  if (aliases.join('\u0000') !== before.aliases.join('\u0000')) patch.aliases = aliases;
  return Object.keys(patch).length ? { kind: 'entity', id: before.id, patch } : null;
}

/** Only the episode fields the owner changed; null when nothing (valid) changed. */
export function episodePatch(before: EpisodeRecord, form: { title: string; importance: number }): MemoryUpdateParams | null {
  const patch: { title?: string; importance?: number } = {};
  const name = form.title.trim();
  if (name && name.length <= 120 && name !== before.title) patch.title = name;
  const imp = Math.min(1, Math.max(0, form.importance));
  if (Number.isFinite(imp) && Math.abs(imp - before.importance) > 1e-9) patch.importance = imp;
  return Object.keys(patch).length ? { kind: 'episode', id: before.id, patch } : null;
}

/**
 * What a delete from the graph forgets: the item itself for an entity, episode or summary node, the fact for a fact
 * (edge or record); nothing for month clusters (synthesised) and mention, co-mention or summarizes links.
 */
export function forgetTarget(x: { kind: string; id: string; factId?: string | null }): ForgetTarget | null {
  switch (x.kind) {
    case 'entity':
    case 'episode':
    case 'summary':
      return { kind: x.kind, id: x.id.startsWith(`${x.kind}:`) ? x.id.slice(x.kind.length + 1) : x.id };
    case 'fact': {
      const id = x.factId ?? (x.id.startsWith('fact:') ? x.id.slice(5) : x.id);
      return id ? { kind: 'fact', id } : null;
    }
    default:
      return null;
  }
}

/** The confirmation's counts for one target. */
export function forgetCounts(target: ForgetTarget): ForgetCounts {
  switch (target.kind) {
    case 'episode':
      return { episodes: 1 };
    case 'fact':
      return { facts: 1 };
    case 'entity':
      return { entities: 1 };
    case 'summary':
      return { summaries: 1 };
    case 'activity':
      return { activityDays: 1 };
  }
}
