import type { GraphEdge, GraphNode } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { synthGraph } from './bench/synth';
import { MAIN_GROUPS, clusterRadius, hitConstellation, layoutConstellation } from './constellation';
import { defaultCard, fanOf } from './faisceau';
import { ALL_GROUPS, maskOf } from './groups';
import { navContext } from './nav';
import { RING_GROUPS, apportion, layoutOpon } from './opon';
import { GraphStore } from './store';

const AREA = { x: 16, y: 100, w: 1248, h: 580 };
const ALL = maskOf(new Set(ALL_GROUPS));
const EVERYTHING = { mask: ALL, from: -1e9, to: 1e9 };
const base = { importance: 0.5, pinned: false, localOnly: false };
const AT = Date.UTC(2026, 9, 21, 10);
const node = (id: string, kind: GraphNode['kind'], subkind: string, label: string, importance = 0.5): GraphNode =>
  ({ ...base, id, kind, subkind, label, importance, firstAt: AT, lastAt: AT }) as GraphNode;
const mention = (a: string, b: string): GraphEdge => ({ id: `mention:${a}:${b}`, kind: 'mention', source: a, target: b, label: null, weight: 1, firstAt: AT, lastAt: AT, validFrom: null, validTo: null, factId: null });

/** A young memory: one person, one project, two moments. */
function few(): GraphStore {
  const store = new GraphStore({ nodes: 100, edges: 100 });
  store.applyPage({
    nodes: [
      node('entity:awa', 'entity', 'person', 'Awa', 0.9),
      node('entity:ifa', 'entity', 'project', 'Projet Ifa', 0.8),
      node('episode:call', 'episode', 'conversation', 'Appel avec Awa'),
      node('episode:note', 'episode', 'remember', 'Note sur le logo', 0.3),
    ],
    edges: [mention('episode:call', 'entity:awa'), mention('episode:call', 'entity:ifa'), mention('episode:note', 'entity:ifa')],
  });
  return store;
}

function many(entities = 2_000, episodes = 8_000): GraphStore {
  const g = synthGraph({ entities, episodes, days: 365, seed: 3 });
  const store = new GraphStore({ nodes: 12_000, edges: 40_000 });
  store.applyPage(g);
  return store;
}

describe('constellation (C)', () => {
  it('few_data_keeps_every_main_hub_and_compact_clusters', () => {
    const l = layoutConstellation(few(), ALL, AREA);
    // Empty categories still get their hub, so a young memory is never a bare arc.
    expect(l.hubs.map((h) => h.group)).toEqual([...MAIN_GROUPS]);
    expect(l.hubs.filter((h) => h.lead === null).map((h) => h.group)).toEqual(['organization', 'topic', 'place']);
    // The hub is the category's most important node; the others sit close to it.
    const moments = l.hubs.find((h) => h.group === 'moments')!;
    expect(moments.count).toBe(2);
    expect(l.slots).toHaveLength(1);
    const s = l.slots[0]!;
    expect(Math.hypot(l.xy[2 * s]! - moments.x, l.xy[2 * s + 1]! - moments.y)).toBeLessThanOrEqual(clusterRadius(1, 1e9));
    // Close to the owner too: the ring shrinks with little data.
    for (const h of l.hubs) expect(Math.hypot(h.x - l.cx, h.y - l.cy)).toBeLessThan(260);
  });

  it('many_nodes_stay_inside_the_area_and_lay_out_fast', () => {
    const store = many();
    const t0 = performance.now();
    const l = layoutConstellation(store, ALL, AREA);
    const ms = performance.now() - t0;
    expect(l.slots.length).toBeGreaterThan(9_000);
    for (const s of l.slots) {
      expect(l.xy[2 * s]!).toBeGreaterThanOrEqual(AREA.x);
      expect(l.xy[2 * s]!).toBeLessThanOrEqual(AREA.x + AREA.w);
      expect(l.xy[2 * s + 1]!).toBeGreaterThanOrEqual(AREA.y - 10);
      expect(l.xy[2 * s + 1]!).toBeLessThanOrEqual(AREA.y + AREA.h + 10);
    }
    // Only catches a runaway layout (about 10 ms on a laptop); the timing itself belongs to the bench.
    expect(ms).toBeLessThan(5_000);
  });

  it('type_filter_removes_hubs_and_hit_finds_dots', () => {
    const store = few();
    const l = layoutConstellation(store, maskOf(new Set(['moments'])), AREA);
    expect(l.hubs.map((h) => h.group)).toEqual(['moments']);
    const s = l.slots[0]!;
    expect(hitConstellation(l, l.xy[2 * s]! + 2, l.xy[2 * s + 1]!, () => true)).toBe(s);
    expect(hitConstellation(l, l.xy[2 * s]! + 2, l.xy[2 * s + 1]!, () => false)).toBeNull();
    expect(hitConstellation(l, 0, 0, () => true)).toBeNull();
  });
});

describe('opon (A)', () => {
  it('apportion_keeps_one_per_category_and_the_total', () => {
    expect(apportion([3, 0, 2], 10)).toEqual([3, 0, 2]);
    const out = apportion([900, 50, 1, 0, 49], 40);
    expect(out.reduce((a, b) => a + b, 0)).toBe(40);
    expect(out[2]).toBe(1);
    expect(out[3]).toBe(0);
    expect(out[0]).toBeGreaterThan(out[1]!);
  });

  it('few_data_makes_compact_even_sectors', () => {
    const l = layoutOpon(few(), EVERYTHING, AREA);
    expect(l.sectors.map((s) => s.group)).toEqual(['person', 'project', 'moments']);
    expect(l.beads).toHaveLength(4);
    for (const b of l.beads) expect(Math.hypot(b.x - l.cx, b.y - l.cy)).toBeCloseTo(l.r.node, 3);
    // Fixed 12° beads, the rest shared as equal gaps: sectors spread around the owner, not crammed on an arc.
    const mids = l.sectors.map((s) => s.mid);
    expect(mids[1]! - mids[0]!).toBeCloseTo(12 + 104, 6);
    expect(mids[2]! - mids[1]!).toBeCloseTo(18 + 104, 6);
  });

  it('many_data_shows_the_most_important_within_the_ring', () => {
    const store = many(400, 1_000);
    const l = layoutOpon(store, EVERYTHING, AREA);
    const cap = Math.floor((2 * Math.PI * l.r.node) / 18);
    expect(l.beads.length).toBeLessThanOrEqual(cap);
    expect(l.sectors.map((s) => s.group)).toEqual([...RING_GROUPS]);
    for (const s of l.sectors) expect(s.shown).toBeLessThan(s.count);
    // Beads never overlap: angles strictly increase.
    for (let i = 1; i < l.beads.length; i++) expect(l.beads[i]!.angle).toBeGreaterThan(l.beads[i - 1]!.angle);
    // Time filters apply: nothing before the first day.
    expect(layoutOpon(store, { mask: ALL, from: -1e9, to: -1e8 }, AREA).beads).toEqual([]);
  });
});

describe('faisceau (B)', () => {
  it('fan_of_an_entity_groups_its_links', () => {
    const store = few();
    const ctx = navContext(store, '2026-10-21', 'UTC');
    const cards = fanOf(store, ctx, 'entity:ifa');
    expect(cards).toEqual([{ group: 'moments', ids: ['episode:call', 'episode:note'] }]);
    expect(defaultCard(cards)).toBe('moments');
    expect(fanOf(store, ctx, 'entity:awa').map((c) => c.group)).toEqual(['moments']);
  });

  it('fan_of_a_day_holds_its_moments_and_who_they_mention', () => {
    const store = few();
    const ctx = navContext(store, '2026-10-21', 'UTC');
    const cards = fanOf(store, ctx, '2026-10-21');
    expect(cards.map((c) => [c.group, c.ids.length])).toEqual([
      ['person', 1],
      ['project', 1],
      ['moments', 2],
    ]);
    expect(defaultCard([])).toBeNull();
  });
});
