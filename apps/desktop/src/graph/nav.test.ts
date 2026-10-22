import type { GraphNode } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { cameraTarget, initialNav, navContext, navReduce, type NavAction, type NavState } from './nav';
import { GraphStore } from './store';

const DAY = 86_400_000;
const TODAY = '2026-10-21';
const at = (d: string, h = 0) => Date.parse(`${d}T00:00:00Z`) + h * 3_600_000;
const base = { importance: 0.5, pinned: false, localOnly: false };
const day = (d: string): GraphNode => ({ ...base, id: `summary:d${d.replaceAll('-', '')}`, kind: 'summary', subkind: 'day', label: d, firstAt: at(d), lastAt: at(d) + DAY });
const week = (d: string): GraphNode => ({ ...base, id: `summary:w${d.replaceAll('-', '')}`, kind: 'summary', subkind: 'week', label: d, firstAt: at(d), lastAt: at(d) + 7 * DAY });
const episode = (id: string, d: string, h = 10): GraphNode => ({ ...base, id: `episode:${id}`, kind: 'episode', subkind: 'conversation', label: id, firstAt: at(d, h), lastAt: at(d, h + 1) });
const entity = (id: string): GraphNode => ({ ...base, id: `entity:${id}`, kind: 'entity', subkind: 'person', label: id, firstAt: at('2026-10-14'), lastAt: at('2026-10-14', 12) });

function setup(nodes: GraphNode[], today = TODAY) {
  const store = new GraphStore({ nodes: 200, edges: 200 });
  store.applyPage({ nodes, edges: [] });
  const ctx = navContext(store, today, 'UTC');
  const run = (...actions: NavAction[]) => actions.reduce((s, a) => navReduce(s, a, ctx), initialNav());
  return { store, ctx, run };
}

const ids = (s: NavState) => s.stack.map((f) => (f.level === 'overview' ? 'overview' : f.id));

const october = () => [
  week('2026-10-12'),
  week('2026-10-19'),
  day('2026-10-14'),
  day('2026-10-13'),
  episode('call', '2026-10-14', 14),
  episode('lunch', '2026-10-14', 12),
  episode('late', '2026-10-14', 20),
  episode('mon', '2026-10-19'),
  entity('awa'),
];

describe('navReduce', () => {
  it('select_builds_breadcrumb', () => {
    const { run } = setup(october());
    const s = run({ type: 'select', id: 'episode:call' });
    expect(ids(s)).toEqual(['overview', 'month:2026-10', 'summary:w20261012', 'summary:d20261014', 'episode:call']);
    expect(s.stack.map((f) => f.level)).toEqual(['overview', 'period', 'period', 'day', 'node']);
    expect(s.inspectorOpen).toBe(true);
    expect(s.timeAge).toBe(7);
    // An entity has no place in time: it is followed from where the owner is.
    expect(ids(navReduce(s, { type: 'select', id: 'entity:awa' }, setup(october()).ctx)).slice(-2)).toEqual(['episode:call', 'entity:awa']);
    expect(run({ type: 'select', id: 'episode:nope' })).toEqual(initialNav());
  });

  it('zoom_in_out_round_trip', () => {
    const { run } = setup(october());
    // Cursor on Wednesday 14 (age 7): overview → its week → the day → its first moment.
    const s = run({ type: 'scrub', delta: 7 }, { type: 'zoomIn' });
    expect(ids(s)).toEqual(['overview', 'month:2026-10', 'summary:w20261012']);
    const d = run({ type: 'scrub', delta: 7 }, { type: 'zoomIn' }, { type: 'zoomIn' });
    expect(ids(d).at(-1)).toBe('summary:d20261014');
    const m = run({ type: 'scrub', delta: 7 }, { type: 'zoomIn' }, { type: 'zoomIn' }, { type: 'zoomIn' });
    expect(ids(m).at(-1)).toBe('episode:lunch');
    const back = run({ type: 'scrub', delta: 7 }, { type: 'zoomIn' }, { type: 'zoomIn' }, { type: 'zoomIn' }, { type: 'zoomOut' }, { type: 'zoomOut' }, { type: 'zoomOut' }, { type: 'zoomOut' });
    expect(ids(back)).toEqual(['overview']);
    expect(back.timeAge).toBe(7);
  });

  it('back_and_crumb', () => {
    const { run } = setup(october());
    const s = run({ type: 'select', id: 'episode:call' }, { type: 'back' });
    expect(ids(s).at(-1)).toBe('summary:d20261014');
    const c = run({ type: 'select', id: 'episode:call' }, { type: 'crumb', index: 1 });
    expect(ids(c)).toEqual(['overview', 'month:2026-10']);
    expect(ids(run({ type: 'select', id: 'episode:call' }, { type: 'crumb', index: 0 }))).toEqual(['overview']);
  });

  it('back_at_overview_is_noop', () => {
    const { run } = setup(october());
    expect(run({ type: 'back' })).toEqual(initialNav());
  });

  it('step_skips_empty_days', () => {
    const { run } = setup([day('2026-10-21'), day('2026-10-19'), day('2026-10-18')]);
    const s = run({ type: 'today' }, { type: 'step', dir: 1 });
    expect(ids(s).at(-1)).toBe('summary:d20261019');
    expect(s.timeAge).toBe(2);
    expect(ids(run({ type: 'today' }, { type: 'step', dir: 1 }, { type: 'step', dir: 1 }, { type: 'step', dir: 1 })).at(-1)).toBe('summary:d20261018');
    expect(ids(run({ type: 'today' }, { type: 'step', dir: -1 })).at(-1)).toBe('summary:d20261021');
    // At overview a step only moves the cursor.
    const o = run({ type: 'step', dir: 1 });
    expect(ids(o)).toEqual(['overview']);
    expect(o.timeAge).toBe(2);
  });

  it('step_moments_within_day', () => {
    const { run } = setup(october());
    const s = run({ type: 'select', id: 'episode:lunch' }, { type: 'step', dir: 1 });
    expect(ids(s).at(-1)).toBe('episode:call');
    expect(ids(run({ type: 'select', id: 'episode:late' }, { type: 'step', dir: 1 })).at(-1)).toBe('episode:late');
    // Tab cycles, wrapping around.
    expect(ids(run({ type: 'select', id: 'episode:late' }, { type: 'cycle', dir: 1 })).at(-1)).toBe('episode:lunch');
    expect(ids(run({ type: 'select', id: 'summary:d20261014' }, { type: 'cycle', dir: -1 })).at(-1)).toBe('episode:late');
  });

  it('jump_two_days_ago', () => {
    const { run } = setup(october());
    const s = run({ type: 'jumpTo', range: { from: at('2026-10-19'), to: at('2026-10-20') } });
    expect(s.timeAge).toBe(2);
    expect(s.stack.at(-1)).toEqual({ level: 'day', id: '2026-10-19' });
    expect(ids(s)).toEqual(['overview', 'month:2026-10', 'summary:w20261019', '2026-10-19']);
    const w = run({ type: 'jumpTo', range: { from: at('2026-10-12'), to: at('2026-10-19') } });
    expect(w.stack.at(-1)).toEqual({ level: 'period', id: 'summary:w20261012' });
    expect(w.timeAge).toBe(9);
  });

  it('jump_long_range_focuses_month', () => {
    const { run } = setup(october());
    const s = run({ type: 'jumpTo', range: { from: at('2026-10-01'), to: at('2026-11-01') } });
    expect(s.stack.at(-1)).toEqual({ level: 'period', id: 'month:2026-10' });
  });

  it('entity_trail_is_capped', () => {
    const { run } = setup([...october(), entity('ben'), entity('cyr')]);
    const s = run({ type: 'select', id: 'episode:call' }, { type: 'select', id: 'entity:awa' }, { type: 'select', id: 'entity:ben' }, { type: 'select', id: 'entity:cyr' });
    expect(ids(s).slice(-3)).toEqual(['episode:call', 'entity:ben', 'entity:cyr']);
  });

  it('step_period_keeps_level', () => {
    // 2026-10-08 has a moment but no week summary: a week step skips it.
    const { run } = setup([...october(), episode('old', '2026-10-08')]);
    const older = run({ type: 'select', id: 'summary:w20261019' }, { type: 'step', dir: 1 });
    expect(older.stack.at(-1)).toEqual({ level: 'period', id: 'summary:w20261012' });
    const none = run({ type: 'select', id: 'summary:w20261012' }, { type: 'step', dir: 1 });
    expect(none.stack.at(-1)).toEqual({ level: 'period', id: 'summary:w20261012' });
    const newer = run({ type: 'select', id: 'summary:w20261012' }, { type: 'step', dir: -1 });
    expect(newer.stack.at(-1)).toEqual({ level: 'period', id: 'summary:w20261019' });
  });

  it('zoom_month_to_week', () => {
    const { run } = setup(october());
    const s = run({ type: 'select', id: 'month:2026-10' }, { type: 'zoomIn' });
    expect(s.stack.at(-1)).toEqual({ level: 'period', id: 'summary:w20261019' });
  });

  it('zoom_in_old_ring_lands_on_month', () => {
    // More than 26 weeks old: the overview shows months there, not weeks.
    const { run } = setup([week('2026-03-02'), day('2026-03-04'), episode('march', '2026-03-04')]);
    const s = run({ type: 'scrub', delta: 231 }, { type: 'zoomIn' });
    expect(s.stack.at(-1)).toEqual({ level: 'period', id: 'month:2026-03' });
  });

  it('future_day_counts_as_today', () => {
    // A moment a little in the future (clock skew) is at age 0, never negative.
    const { run } = setup([day('2026-10-22'), day('2026-10-19')]);
    expect(run({ type: 'step', dir: 1 }).timeAge).toBe(2);
    expect(run({ type: 'scrub', delta: 2 }, { type: 'step', dir: -1 }).timeAge).toBe(0);
  });

  it('scrub_is_clamped', () => {
    const { run } = setup(october());
    expect(run({ type: 'scrub', delta: -5 }).timeAge).toBe(0);
    expect(run({ type: 'scrub', delta: 500 }).timeAge).toBe(8); // oldest day with content: 2026-10-13
    expect(run({ type: 'scrub', delta: 2.5 }).timeAge).toBe(2.5);
  });

  it('focused_node_deleted_pops_back', () => {
    const { store, ctx, run } = setup(october());
    const s = run({ type: 'select', id: 'episode:call' });
    store.applyChanged({ kinds: ['episode'], upserted: [], deleted: ['episode:call'], full: false });
    expect(ids(navReduce(s, { type: 'deleted', id: 'episode:call' }, ctx)).at(-1)).toBe('summary:d20261014');
    const d = run({ type: 'select', id: 'summary:d20261014' });
    expect(ids(navReduce(d, { type: 'deleted', id: 'summary:w20261012' }, ctx))).toEqual(['overview', 'month:2026-10']);
    expect(navReduce(d, { type: 'deleted', id: 'entity:awa' }, ctx)).toBe(d);
  });

  it('rebase_keeps_focus', () => {
    const { store, ctx, run } = setup(october());
    const s = run({ type: 'select', id: 'episode:call' });
    const r = navReduce(s, { type: 'rebase', from: ctx.today, today: '2026-10-22' }, ctx);
    expect(r.stack).toEqual(s.stack);
    expect(r.timeAge).toBe(s.timeAge + 1);
    // The old day travels in the action: a context already rebuilt for the new day still shifts by one.
    const next = navContext(store, '2026-10-22', 'UTC');
    expect(navReduce(s, { type: 'rebase', from: ctx.today, today: '2026-10-22' }, next).timeAge).toBe(s.timeAge + 1);
  });

  it('today_fit_inspector', () => {
    const { run } = setup(october());
    const t = run({ type: 'scrub', delta: 6 }, { type: 'today' });
    expect(t.timeAge).toBe(0);
    expect(t.stack.at(-1)).toEqual({ level: 'day', id: TODAY });
    const f = run({ type: 'select', id: 'episode:call' }, { type: 'fit' });
    expect(ids(f)).toEqual(['overview']);
    expect(f.timeAge).toBe(7);
    expect(f.inspectorOpen).toBe(false);
    expect(run({ type: 'select', id: 'episode:call' }, { type: 'closeInspector' }).inspectorOpen).toBe(false);
    expect(run({ type: 'select', id: 'episode:call' }, { type: 'closeInspector' }, { type: 'inspect' }).inspectorOpen).toBe(true);
    expect(run({ type: 'inspect' }).inspectorOpen).toBe(false);
  });
});

describe('cameraTarget', () => {
  it('camera_target_by_level', () => {
    const { run } = setup(october());
    const pos = { of: (id: string) => (id === 'missing' ? null : ([1, 2, 3] as [number, number, number])), radius: 30 };
    const period = run({ type: 'scrub', delta: 7 }, { type: 'zoomIn' });
    expect(cameraTarget(period, pos)).toEqual({ target: [1, 2, 3], distance: 40 });
    expect(cameraTarget(run({ type: 'select', id: 'summary:d20261014' }), pos).distance).toBe(14);
    expect(cameraTarget(run({ type: 'select', id: 'episode:call' }), pos).distance).toBe(6);
    const o0 = cameraTarget(initialNav(), pos);
    const o7 = cameraTarget(run({ type: 'scrub', delta: 7 }), pos);
    expect(o0.distance).toBeGreaterThan(40);
    // The overview target slides along the arm with the time cursor.
    expect(o7.target).not.toEqual(o0.target);
  });
});
