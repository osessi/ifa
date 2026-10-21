import type { GraphEdge, GraphNode } from '@ifa/protocol';
import { graphNodeSchema } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { synthGraph } from './bench/synth';
import { GraphStore, TIER_BUDGET } from './store';

const DAY = 86_400_000;
const at = (d: string) => Date.parse(`${d}T00:00:00Z`);

function node(id: string, o: Partial<GraphNode> = {}): GraphNode {
  const kind = id.slice(0, id.indexOf(':')) as GraphNode['kind'];
  return {
    id,
    kind,
    subkind: kind === 'entity' ? 'person' : kind === 'episode' ? 'conversation' : 'day',
    label: id,
    firstAt: at('2026-10-01'),
    lastAt: at('2026-10-01') + 3_600_000,
    importance: 0.5,
    pinned: false,
    localOnly: false,
    ...o,
  };
}

function edge(source: string, target: string, o: Partial<GraphEdge> = {}): GraphEdge {
  return {
    id: `mention:${source}:${target}`,
    kind: 'mention',
    source,
    target,
    label: null,
    weight: 1,
    firstAt: at('2026-10-01'),
    lastAt: at('2026-10-01'),
    validFrom: null,
    validTo: null,
    factId: null,
    ...o,
  };
}

const week = (monday: string) =>
  node(`summary:w${monday.replaceAll('-', '')}`, { subkind: 'week', label: monday, firstAt: at(monday), lastAt: at(monday) + 7 * DAY });

describe('synthGraph', () => {
  it('synth_is_deterministic_and_valid', () => {
    const a = synthGraph({ entities: 50, episodes: 400, days: 60, seed: 7 });
    const b = synthGraph({ entities: 50, episodes: 400, days: 60, seed: 7 });
    expect(JSON.stringify(a)).toBe(JSON.stringify(b));
    for (const n of a.nodes) expect(graphNodeSchema.safeParse(n).success).toBe(true);
    const ids = new Set(a.nodes.map((n) => n.id));
    expect(ids.size).toBe(a.nodes.length);
    for (const e of a.edges) expect(ids.has(e.source) && ids.has(e.target)).toBe(true);
    expect(a.nodes.some((n) => n.subkind === 'week')).toBe(true);
    expect(a.edges.some((e) => e.kind === 'summarizes')).toBe(true);
  });
});

describe('GraphStore', () => {
  it('budget_never_exceeded', () => {
    const g = synthGraph({ entities: 20_000, episodes: 180_000, days: 3650, seed: 1 });
    const store = new GraphStore(TIER_BUDGET.low);
    const summaries = g.nodes.filter((n) => n.kind === 'summary');
    const rest = g.nodes.filter((n) => n.kind !== 'summary').sort((a, b) => b.importance - a.importance);
    store.applyPage({ nodes: summaries, edges: [] });
    const pages = Math.ceil(rest.length / 2000);
    const edgesPerPage = Math.ceil(g.edges.length / pages);
    for (let i = 0; i < pages; i++) {
      // Edges whose ends are not loaded are dropped by the store, as for a real page.
      store.applyPage({ nodes: rest.slice(i * 2000, (i + 1) * 2000), edges: g.edges.slice(i * edgesPerPage, (i + 1) * edgesPerPage) });
      expect(store.nodeCount).toBeLessThanOrEqual(10_000);
      expect(store.edgeCount).toBeLessThanOrEqual(30_000);
    }
    for (const s of summaries) expect(store.slotOf(s.id)).toBeDefined();
    expect(store.nodeCount).toBe(10_000);
    expect(store.edgeCount).toBeGreaterThan(0);
  }, 20_000);

  it('month_clusters_from_weeks', () => {
    const store = new GraphStore({ nodes: 100, edges: 100 });
    store.applyPage({ nodes: [week('2026-09-28'), week('2026-10-05')], edges: [] });
    const slot = store.slotOf('month:2026-10');
    expect(slot).toBeDefined();
    const m = store.node(slot!);
    expect(m).toMatchObject({ kind: 'month', synthetic: true, weeks: ['summary:w20260928', 'summary:w20261005'] });
    expect(store.buffers.flags[slot!]! & 4).toBe(4);
    expect([...store.childrenOf(slot!)].map((s) => store.node(s).id).sort()).toEqual(['summary:w20260928', 'summary:w20261005']);
    expect(store.slotOf('month:2026-09')).toBeUndefined();

    store.applyChanged({ kinds: ['summary'], upserted: [], deleted: ['summary:w20260928'], full: false });
    expect(store.node(store.slotOf('month:2026-10')!)).toMatchObject({ weeks: ['summary:w20261005'] });
    store.applyChanged({ kinds: ['summary'], upserted: [], deleted: ['summary:w20261005'], full: false });
    expect(store.slotOf('month:2026-10')).toBeUndefined();
  });

  it('children_of_week_and_day', () => {
    const store = new GraphStore({ nodes: 100, edges: 100 });
    const day = node('summary:d20261006', { subkind: 'day', label: '2026-10-06', firstAt: at('2026-10-06'), lastAt: at('2026-10-07') });
    const other = node('summary:d20261013', { subkind: 'day', label: '2026-10-13', firstAt: at('2026-10-13'), lastAt: at('2026-10-14') });
    const ep = node('episode:e1', { firstAt: at('2026-10-06') + 3_600_000, lastAt: at('2026-10-06') + 7_200_000 });
    store.applyPage({ nodes: [week('2026-10-05'), day, other, ep], edges: [] });
    const names = (slot: number) => [...store.childrenOf(slot)].map((s) => store.node(s).id);
    expect(names(store.slotOf('summary:w20261005')!)).toEqual(['summary:d20261006']);
    expect(names(store.slotOf('summary:d20261006')!)).toEqual(['episode:e1']);
    expect(names(store.slotOf('episode:e1')!)).toEqual([]);
  });

  it('deleted_never_resurrected_by_late_page', () => {
    const store = new GraphStore({ nodes: 100, edges: 100 });
    store.applyPage({ nodes: [node('entity:a'), node('episode:x')], edges: [edge('episode:x', 'entity:a')] });
    store.applyChanged({ kinds: ['entity'], upserted: [], deleted: ['entity:a'], full: false });
    expect(store.slotOf('entity:a')).toBeUndefined();
    expect(store.edgeCount).toBe(0);
    store.applyPage({ nodes: [node('entity:a'), node('episode:y')], edges: [edge('episode:x', 'entity:a'), edge('episode:y', 'entity:a')] });
    store.applyLookup({ nodes: [node('entity:a')], edges: [edge('episode:x', 'entity:a')] });
    expect(store.slotOf('entity:a')).toBeUndefined();
    expect(store.edgeCount).toBe(0);
    store.clear();
    store.applyPage({ nodes: [node('entity:a')], edges: [] });
    expect(store.slotOf('entity:a')).toBeDefined();
  });

  it('deleted_fact_edge_stays_gone', () => {
    const store = new GraphStore({ nodes: 100, edges: 100 });
    const fact = edge('entity:a', 'entity:b', { id: 'fact:f1', kind: 'fact', factId: 'f1', label: 'works_with' });
    store.applyPage({ nodes: [node('entity:a'), node('entity:b')], edges: [fact] });
    expect(store.edgeCount).toBe(1);
    expect(store.applyChanged({ kinds: ['fact'], upserted: ['f1'], deleted: [], full: false }).refetch.sort()).toEqual(['entity:a', 'entity:b']);
    store.applyChanged({ kinds: ['fact'], upserted: [], deleted: ['f1'], full: false });
    expect(store.edgeCount).toBe(0);
    store.applyLookup({ nodes: [node('entity:a')], edges: [fact] });
    expect(store.edgeCount).toBe(0);
  });

  it('changed_upserts_become_refetch', () => {
    const store = new GraphStore({ nodes: 100, edges: 100 });
    store.applyPage({ nodes: [node('entity:a')], edges: [] });
    const r = store.applyChanged({ kinds: ['entity', 'episode'], upserted: ['entity:a', 'episode:new'], deleted: [], full: false });
    expect(r).toEqual({ refetch: ['entity:a', 'episode:new'], reload: false });
  });

  it('changed_full_means_reload', () => {
    const store = new GraphStore({ nodes: 100, edges: 100 });
    store.applyPage({ nodes: [node('entity:a'), node('entity:b')], edges: [] });
    const r = store.applyChanged({ kinds: ['entity'], upserted: [], deleted: ['entity:a'], full: true });
    expect(r.reload).toBe(true);
    expect(store.slotOf('entity:a')).toBeUndefined();
    expect(store.slotOf('entity:b')).toBeDefined();
  });

  it('slots_reused_after_delete', () => {
    const store = new GraphStore({ nodes: 3, edges: 2 });
    const before = store.buffers.firstDay;
    store.applyPage({ nodes: [node('entity:a'), node('entity:b'), node('entity:c')], edges: [edge('entity:a', 'entity:b')] });
    const slotA = store.slotOf('entity:a');
    store.applyChanged({ kinds: ['entity'], upserted: [], deleted: ['entity:a'], full: false });
    store.applyPage({ nodes: [node('entity:d')], edges: [edge('entity:d', 'entity:b'), edge('entity:d', 'entity:c'), edge('entity:b', 'entity:c')] });
    expect(store.slotOf('entity:d')).toBe(slotA);
    expect(store.buffers.firstDay).toBe(before);
    expect(store.buffers.firstDay.length).toBe(3);
    expect(store.nodeCount).toBe(3);
    expect(store.edgeCount).toBe(2);
    expect([...store.neighbours(store.slotOf('entity:d')!)].sort()).toEqual([store.slotOf('entity:b'), store.slotOf('entity:c')].sort());
  });

  it('full_store_replaces_least_important_outside_range', () => {
    const store = new GraphStore({ nodes: 3, edges: 10 });
    const old = (id: string, importance: number) => node(id, { importance, firstAt: at('2025-01-01'), lastAt: at('2025-01-02') });
    store.applyPage({ nodes: [old('episode:a', 0.9), old('episode:b', 0.1), node('summary:d1', { subkind: 'day', importance: 0 })], edges: [] });
    store.applyPage({ nodes: [node('episode:c')], edges: [] });
    expect(store.slotOf('episode:c')).toBeUndefined(); // no range yet: nothing to replace
    expect(store.evictOutside({ from: at('2026-10-01'), to: at('2026-10-02') })).toBe(2);
    expect(store.nodeCount).toBe(1);
    store.applyPage({ nodes: [old('episode:a', 0.9), old('episode:b', 0.1)], edges: [] });
    store.applyPage({ nodes: [node('episode:c')], edges: [] });
    expect(store.slotOf('episode:c')).toBeDefined();
    expect(store.slotOf('episode:b')).toBeUndefined();
    expect(store.slotOf('summary:d1')).toBeDefined();
  });

  it('buffers_follow_nodes', () => {
    const store = new GraphStore({ nodes: 10, edges: 10 });
    store.applyPage({ nodes: [node('entity:a', { pinned: true, localOnly: true, importance: 0.75 })], edges: [] });
    const s = store.slotOf('entity:a')!;
    expect(store.buffers.flags[s]).toBe(3);
    expect(store.buffers.importance[s]).toBeCloseTo(0.75);
    const v = store.version;
    store.applyLookup({ nodes: [node('entity:a', { label: 'Awa' })], edges: [] });
    expect(store.node(s).label).toBe('Awa');
    expect(store.version).toBeGreaterThan(v);
  });
});
