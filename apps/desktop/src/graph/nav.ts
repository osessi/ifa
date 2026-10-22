import { LOD, ageOf, arcOf, dayKeyOf, lodVisible, spiralPoint } from './spiral';
import type { GraphStore } from './store';

/** What the owner looks at: the whole spiral, a week or month, a day (summary id, or a day key without one), a node. */
export type Focus =
  | { level: 'overview' }
  | { level: 'period'; id: string }
  | { level: 'day'; id: string }
  | { level: 'node'; id: string };
type Focused = Exclude<Focus, { level: 'overview' }>;

export interface NavState {
  /** `[overview, …]`: the breadcrumb. */
  stack: Focus[];
  /** The time cursor, in days before today. */
  timeAge: number;
  inspectorOpen: boolean;
}

export type NavAction =
  | { type: 'select'; id: string }
  | { type: 'zoomIn' }
  | { type: 'zoomOut' }
  | { type: 'back' }
  | { type: 'crumb'; index: number }
  /** +1 = older. */
  | { type: 'step'; dir: 1 | -1 }
  /** The moments of the focused day, wrapping around. */
  | { type: 'cycle'; dir: 1 | -1 }
  | { type: 'scrub'; delta: number }
  | { type: 'jumpTo'; range: { from: number; to: number } }
  | { type: 'today' }
  | { type: 'fit' }
  | { type: 'inspect' }
  | { type: 'closeInspector' }
  | { type: 'deleted'; id: string }
  /** Midnight passed: `from` is the old day (the context may already be the new day's). */
  | { type: 'rebase'; from: string; today: string };

/** What the reducer needs to know about the loaded graph (built from the store by `navContext`). */
export interface NavContext {
  today: string;
  /** The focus for a node id, a month cluster id or a day key; null when unknown. */
  focusOf(id: string): Focused | null;
  /** Episode → its day; day → its week; week → its month; anything else → null. */
  parentOf(id: string): Focused | null;
  /** Month → weeks; week → days with content; day → moments; all in time order. */
  childrenOf(id: string): Focused[];
  /** Ages covered, `[newest, oldest]`; null for what has no place in time (entities). */
  ageSpan(id: string): [number, number] | null;
  /** Day keys with content, newest first. */
  days: readonly string[];
  dayKeyOf(ms: number): string;
}

export const initialNav = (): NavState => ({ stack: [{ level: 'overview' }], timeAge: 0, inspectorOpen: false });

const top = (s: NavState) => s.stack[s.stack.length - 1]!;
const clampAge = (a: number, ctx: NavContext) => Math.max(0, Math.min(a, oldest(ctx)));
/** Age of a day key, clamped at 0 (a day slightly in the future, from clock skew, is today). */
const ageAt = (k: string, ctx: NavContext) => Math.max(0, ageOf(k, ctx.today));
const oldest = (ctx: NavContext) => (ctx.days.length ? ageAt(ctx.days[ctx.days.length - 1]!, ctx) : 0);
const isPeriod = (id: string) => (id.startsWith('month:') ? 'month' : 'week');
/** Entities followed one after another keep only the last ones in the breadcrumb. */
const ENTITY_TAIL = 2;

/** Distance from the cursor to a span (0 inside it). */
function gap(age: number, span: [number, number] | null): number {
  if (!span) return Infinity;
  return age < span[0] ? span[0] - age : age > span[1] ? age - span[1] : 0;
}

/** `f` with its ancestors (oldest first). */
function chain(f: Focused, ctx: NavContext): Focused[] {
  const out = [f];
  for (let p = ctx.parentOf(f.id); p && out.length < 5; p = ctx.parentOf(p.id)) out.unshift(p);
  return out;
}

/**
 * Focuses `f`: a node with a place in time gets its full time chain as breadcrumb; one without (an entity) is
 * followed from where the owner is. The cursor moves into the focus when it lies outside it.
 */
function focus(s: NavState, f: Focused, ctx: NavContext, inspectorOpen = s.inspectorOpen): NavState {
  const c = chain(f, ctx);
  let stack: Focus[];
  if (c.length > 1 || f.level !== 'node') {
    stack = [{ level: 'overview' }, ...c];
  } else {
    const at = s.stack.findIndex((x) => x.level !== 'overview' && x.id === f.id);
    stack = at > 0 ? s.stack.slice(0, at + 1) : [...s.stack, f];
    // The trailing entities (no place in time) are capped, oldest dropped.
    let first = stack.length;
    while (first > 1 && isEntity(stack[first - 1]!, ctx)) first--;
    const extra = stack.length - first - ENTITY_TAIL;
    if (extra > 0) stack = [...stack.slice(0, first), ...stack.slice(first + extra)];
  }
  const span = ctx.ageSpan(f.id);
  const timeAge = span && gap(s.timeAge, span) > 0 ? Math.max(0, span[0]) : s.timeAge;
  return { stack, timeAge, inspectorOpen };
}

const isEntity = (f: Focus, ctx: NavContext) => f.level === 'node' && ctx.ageSpan(f.id) === null;

/** The day with content nearest `age`. */
function dayNear(age: number, ctx: NavContext): string | null {
  let best: string | null = null;
  let d = Infinity;
  for (const k of ctx.days) {
    const g = Math.abs(ageAt(k, ctx) - age);
    if (g < d) [best, d] = [k, g];
  }
  return best;
}

/** The next day with content strictly older (`dir` +1) than `oldestAge`, or newer (−1) than `newestAge`. */
function nextDay(dir: 1 | -1, newestAge: number, oldestAge: number, ctx: NavContext): string | null {
  const ages = ctx.days.map((k) => ageAt(k, ctx));
  // `days` is newest first: the first older one, or the last newer one.
  if (dir === 1) return ctx.days[ages.findIndex((a) => a > oldestAge)] ?? null;
  for (let i = ages.length - 1; i >= 0; i--) if (ages[i]! < newestAge) return ctx.days[i]!;
  return null;
}

function step(s: NavState, dir: 1 | -1, ctx: NavContext): NavState {
  const f = top(s);
  if (f.level === 'overview') {
    const k = nextDay(dir, s.timeAge, s.timeAge, ctx);
    return k ? { ...s, timeAge: ageAt(k, ctx) } : s;
  }
  if (f.level === 'node') {
    const parent = ctx.parentOf(f.id);
    if (!parent) return s;
    const sib = ctx.childrenOf(parent.id);
    const next = sib[sib.findIndex((x) => x.id === f.id) + dir];
    return next ? focus(s, next, ctx) : s;
  }
  const span = ctx.ageSpan(f.id);
  if (!span) return s;
  for (let k = nextDay(dir, span[0], span[1], ctx); k; k = nextDay(dir, ageAt(k, ctx), ageAt(k, ctx), ctx)) {
    const day = ctx.focusOf(k)!;
    if (f.level === 'day') return { ...focus(s, day, ctx), timeAge: ageAt(k, ctx) };
    // A period steps to the next period of the same kind (week or month); days without one are skipped.
    const same = chain(day, ctx).find((x) => x.level === 'period' && isPeriod(x.id) === isPeriod(f.id) && x.id !== f.id);
    if (same) return { ...focus(s, same, ctx), timeAge: ageAt(k, ctx) };
  }
  return s;
}

function zoomIn(s: NavState, ctx: NavContext): NavState {
  const f = top(s);
  if (f.level === 'overview') {
    const k = dayNear(s.timeAge, ctx);
    if (!k) return s;
    const day = ctx.focusOf(k)!;
    const age = ageAt(k, ctx);
    const week = ctx.parentOf(day.id);
    // Old rings show months from the overview, not weeks: land on what is on screen.
    const month = week && !lodVisible(LOD.WEEK, age, Infinity) ? ctx.parentOf(week.id) : null;
    return focus({ ...s, timeAge: age }, month ?? week ?? day, ctx);
  }
  if (f.level === 'node') return s;
  const children = ctx.childrenOf(f.id);
  if (f.level === 'day') return children[0] ? focus(s, children[0], ctx) : s;
  let best: Focused | undefined;
  for (const c of children) if (!best || gap(s.timeAge, ctx.ageSpan(c.id)) < gap(s.timeAge, ctx.ageSpan(best.id))) best = c;
  return best ? focus(s, best, ctx) : s;
}

function pop(s: NavState, to: number): NavState {
  const n = Math.max(1, Math.min(to, s.stack.length));
  if (n === s.stack.length) return s;
  return { ...s, stack: s.stack.slice(0, n), inspectorOpen: n > 1 && s.inspectorOpen };
}

/** The navigation reducer: every control (click, keys, trackpad, search, voice, timeline) is one of its actions. */
export function navReduce(s: NavState, a: NavAction, ctx: NavContext): NavState {
  switch (a.type) {
    case 'select': {
      const f = ctx.focusOf(a.id);
      return f ? focus(s, f, ctx, true) : s;
    }
    case 'zoomIn':
      return zoomIn(s, ctx);
    case 'zoomOut':
    case 'back':
      return pop(s, s.stack.length - 1);
    case 'crumb': {
      const p = pop(s, a.index + 1);
      return p === s ? s : { ...p, inspectorOpen: p.stack.length > 1 };
    }
    case 'step':
      return step(s, a.dir, ctx);
    case 'cycle': {
      const f = top(s);
      if (f.level === 'day') {
        const m = ctx.childrenOf(f.id);
        return m.length ? focus(s, m[a.dir === 1 ? 0 : m.length - 1]!, ctx) : s;
      }
      if (f.level !== 'node') return s;
      const parent = ctx.parentOf(f.id);
      if (!parent) return s;
      const m = ctx.childrenOf(parent.id);
      const i = m.findIndex((x) => x.id === f.id);
      return focus(s, m[(i + a.dir + m.length) % m.length]!, ctx);
    }
    case 'scrub':
      return { ...s, timeAge: clampAge(s.timeAge + a.delta, ctx) };
    case 'jumpTo': {
      const from = ctx.dayKeyOf(a.range.from);
      const to = ctx.dayKeyOf(Math.max(a.range.from, a.range.to - 1));
      const day = ctx.focusOf(from) ?? { level: 'day', id: from };
      const week = ctx.parentOf(day.id);
      // A day, a week (up to 7 days), else the month the range starts in.
      const days = ageOf(from, to);
      const month = days > 6 ? (ctx.focusOf(`month:${from.slice(0, 7)}`) ?? (week && ctx.parentOf(week.id))) : null;
      const f = days === 0 ? day : (month ?? week ?? day);
      return { ...focus(s, f, ctx), timeAge: ageAt(from, ctx) };
    }
    case 'today':
      return { ...focus(s, ctx.focusOf(ctx.today) ?? { level: 'day', id: ctx.today }, ctx), timeAge: 0 };
    case 'fit':
      return { stack: [{ level: 'overview' }], timeAge: s.timeAge, inspectorOpen: false };
    case 'inspect':
      return s.stack.length > 1 && !s.inspectorOpen ? { ...s, inspectorOpen: true } : s;
    case 'closeInspector':
      return s.inspectorOpen ? { ...s, inspectorOpen: false } : s;
    case 'deleted': {
      // Ancestors come first in the stack, so cutting at the deleted focus drops its descendants too.
      const i = s.stack.findIndex((f) => f.level !== 'overview' && f.id === a.id);
      return i > 0 ? pop(s, i) : s;
    }
    case 'rebase':
      return { ...s, timeAge: Math.max(0, s.timeAge + ageOf(a.from, a.today)) };
  }
}

type V3 = [number, number, number];
export const FOCUS_DISTANCE = { period: 40, day: 14, node: 6 } as const;
/** Overview distance per unit of spiral radius (fits the disc in a 50° field of view). */
const OVERVIEW_K = 2.2;
const MIN_OVERVIEW = 45;
const OVERVIEW_SLIDE = 0.5;

/** Where the camera looks and from how far: the focus, or (overview) the arm at the time cursor. */
export function cameraTarget(s: NavState, positions: { of(id: string): V3 | null; radius: number }): { target: V3; distance: number } {
  const f = top(s);
  const p = f.level === 'overview' ? null : positions.of(f.id);
  if (f.level !== 'overview' && p) return { target: p, distance: FOCUS_DISTANCE[f.level] };
  const out = new Float32Array(3);
  spiralPoint(arcOf(s.timeAge), out, 0);
  // Halfway to the cursor's place on the arm: it slides with time while the whole disc stays in view.
  return { target: [out[0]! * OVERVIEW_SLIDE, 0, out[2]! * OVERVIEW_SLIDE], distance: Math.max(MIN_OVERVIEW, OVERVIEW_K * positions.radius) };
}

const DATE = /^\d{4}-\d{2}-\d{2}$/;
const DAY_MS = 86_400_000;
const addDays = (key: string, n: number) => new Date(Date.parse(`${key}T00:00:00Z`) + n * DAY_MS).toISOString().slice(0, 10);

/** The reducer's view of the loaded graph for `today` (rebuild it when the store's version or the day changes). */
export function navContext(store: GraphStore, today: string, timeZone: string): NavContext {
  const keyOf = (ms: number) => dayKeyOf(ms, timeZone);
  const summaryKey = (n: { label: string; firstAt: number }) => (DATE.test(n.label) ? n.label : keyOf(n.firstAt));
  const days = new Map<string, { summary?: string; moments: { id: string; at: number }[] }>();
  const dayEntry = (k: string) => days.get(k) ?? days.set(k, { moments: [] }).get(k)!;
  const dayOfSummary = new Map<string, string>();
  const weekOfDay = new Map<string, string>();
  const weekDays = new Map<string, string[]>(); // week → its 7 keys
  const monthOfWeek = new Map<string, string>();
  const monthWeeks = new Map<string, string[]>();
  const dayOfEpisode = new Map<string, string>();
  const entities = new Set<string>();

  for (const slot of store.live()) {
    const n = store.node(slot);
    if (n.kind === 'month') {
      monthWeeks.set(n.id, n.weeks);
      for (const w of n.weeks) monthOfWeek.set(w, n.id);
    } else if (n.kind === 'summary' && n.subkind === 'week') {
      const monday = summaryKey(n);
      const keys = Array.from({ length: 7 }, (_, k) => addDays(monday, k));
      weekDays.set(n.id, keys);
      for (const k of keys) weekOfDay.set(k, n.id);
    } else if (n.kind === 'summary') {
      const k = summaryKey(n);
      dayEntry(k).summary = n.id;
      dayOfSummary.set(n.id, k);
    } else if (n.kind === 'episode') {
      const k = keyOf(n.firstAt);
      dayEntry(k).moments.push({ id: n.id, at: n.firstAt });
      dayOfEpisode.set(n.id, k);
    } else {
      entities.add(n.id);
    }
  }
  for (const d of days.values()) d.moments.sort((a, b) => a.at - b.at || (a.id < b.id ? -1 : 1));
  const contentDays = [...days.keys()].sort().reverse();
  const age = (k: string) => Math.max(0, ageOf(k, today));
  const dayKey = (id: string) => (DATE.test(id) ? id : dayOfSummary.get(id));
  const dayFocus = (k: string): Focused => ({ level: 'day', id: days.get(k)?.summary ?? k });
  const span = (keys: string[]): [number, number] | null => {
    const ages = keys.filter((k) => days.has(k)).map(age);
    const all = ages.length ? ages : keys.map(age);
    return all.length ? [Math.min(...all), Math.max(...all)] : null;
  };

  const ctx: NavContext = {
    today,
    days: contentDays,
    dayKeyOf: keyOf,
    focusOf(id) {
      if (DATE.test(id)) return dayFocus(id);
      if (dayOfSummary.has(id)) return { level: 'day', id };
      if (weekDays.has(id) || monthWeeks.has(id)) return { level: 'period', id };
      if (dayOfEpisode.has(id) || entities.has(id)) return { level: 'node', id };
      return null;
    },
    parentOf(id) {
      const ep = dayOfEpisode.get(id);
      if (ep) return dayFocus(ep);
      const k = dayKey(id);
      if (k) {
        const w = weekOfDay.get(k);
        return w ? { level: 'period', id: w } : null;
      }
      const m = monthOfWeek.get(id);
      return m ? { level: 'period', id: m } : null;
    },
    childrenOf(id) {
      const weeks = monthWeeks.get(id);
      if (weeks) return weeks.filter((w) => weekDays.has(w)).sort((a, b) => (weekDays.get(a)![0]! < weekDays.get(b)![0]! ? -1 : 1)).map((w) => ({ level: 'period', id: w }));
      const keys = weekDays.get(id);
      if (keys) return keys.filter((k) => days.has(k)).map(dayFocus);
      const k = dayKey(id);
      return k ? (days.get(k)?.moments ?? []).map((m) => ({ level: 'node', id: m.id })) : [];
    },
    ageSpan(id) {
      const k = dayKey(id) ?? dayOfEpisode.get(id);
      if (k) return [age(k), age(k)];
      const keys = weekDays.get(id);
      if (keys) return span(keys);
      const weeks = monthWeeks.get(id);
      if (weeks) return span(weeks.flatMap((w) => weekDays.get(w) ?? []));
      return null;
    },
  };
  return ctx;
}
