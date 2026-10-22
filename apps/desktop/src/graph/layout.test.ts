import type { GraphEdge, GraphNode } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { bloomOffsets, flightStart, hash01, placeAll } from './layout';
import { MAX_DRIFT, simulate } from './layout.worker';
import { LOD, R0, arcOf, spiralPoint } from './spiral';
import { GraphStore } from './store';

const DAY = 86_400_000;
const TZ = 'UTC';
const TODAY = '2026-10-21';
const at = (d: string, h = 0) => Date.parse(`${d}T00:00:00Z`) + h * 3_600_000;
const keyOf = (ms: number) => new Date(ms).toISOString().slice(0, 10);

const base = { importance: 0.5, pinned: false, localOnly: false };
const day = (d: string): GraphNode => ({ ...base, id: `summary:d${d.replaceAll('-', '')}`, kind: 'summary', subkind: 'day', label: d, firstAt: at(d), lastAt: at(d) + DAY });
const week = (d: string): GraphNode => ({ ...base, id: `summary:w${d.replaceAll('-', '')}`, kind: 'summary', subkind: 'week', label: d, firstAt: at(d), lastAt: at(d) + 7 * DAY });
const episode = (id: string, d: string): GraphNode => ({ ...base, id: `episode:${id}`, kind: 'episode', subkind: 'conversation', label: id, firstAt: at(d, 10), lastAt: at(d, 11) });
const entity = (id: string, subkind: GraphNode['subkind'], d: string): GraphNode => ({ ...base, id: `entity:${id}`, kind: 'entity', subkind, label: id, firstAt: at(d), lastAt: at(d, 12) });
const mention = (e: string, n: string): GraphEdge => ({
  id: `mention:${e}:${n}`,
  kind: 'mention',
  source: `episode:${e}`,
  target: `entity:${n}`,
  label: null,
  weight: 1,
  firstAt: 0,
  lastAt: 0,
  validFrom: null,
  validTo: null,
  factId: null,
});

function sample(): { nodes: GraphNode[]; edges: GraphEdge[] } {
  const days = Array.from({ length: 21 }, (_, i) => keyOf(at(TODAY) - i * DAY));
  return {
    nodes: [
      ...days.map(day),
      week('2026-10-12'),
      week('2026-10-05'),
      episode('e1', '2026-10-20'),
      episode('e2', '2026-10-14'),
      entity('awa', 'person', '2026-10-20'),
      entity('cotonou', 'topic', '2026-10-14'),
    ],
    edges: [mention('e1', 'awa'), mention('e2', 'awa'), mention('e2', 'cotonou')],
  };
}

function layout(nodes: GraphNode[], edges: GraphEdge[], today = TODAY) {
  const store = new GraphStore({ nodes: 200, edges: 200 });
  store.applyPage({ nodes, edges });
  const out = new Float32Array(3 * store.capacity);
  placeAll(store, today, TZ, out);
  const pos = (id: string) => Array.from(out.subarray(3 * store.slotOf(id)!, 3 * store.slotOf(id)! + 3));
  return { store, out, pos };
}

const spiral = (age: number) => {
  const p = new Float32Array(3);
  spiralPoint(arcOf(age), p, 0);
  return Array.from(p);
};

describe('layout', () => {
  it('hash01_is_stable_and_in_range', () => {
    expect(hash01('entity:awa', 'x')).toBe(hash01('entity:awa', 'x'));
    expect(hash01('entity:awa', 'x')).not.toBe(hash01('entity:awa', 'y'));
    for (let i = 0; i < 200; i++) {
      const h = hash01(`episode:e${i}`, 'r');
      expect(h).toBeGreaterThanOrEqual(0);
      expect(h).toBeLessThan(1);
    }
  });

  it('today_is_at_centre', () => {
    const { nodes, edges } = sample();
    const { pos } = layout(nodes, edges);
    const today = pos('summary:d20261021');
    expect(Math.hypot(...today)).toBeCloseTo(R0, 5);
    for (const n of nodes.filter((x) => x.subkind === 'day' && x.label !== TODAY)) expect(Math.hypot(...pos(n.id))).toBeGreaterThan(R0);
  });

  it('weeks_below_days', () => {
    const { nodes, edges } = sample();
    const { pos } = layout(nodes, edges);
    const w = pos('summary:w20261012');
    const days = [12, 13, 14, 15, 16, 17, 18].map((d) => spiral(21 - d));
    expect(w[1]).toBeCloseTo(-2.2, 5);
    expect(w[0]).toBeCloseTo(days.reduce((s, p) => s + p[0]!, 0) / 7, 4);
    expect(w[2]).toBeCloseTo(days.reduce((s, p) => s + p[2]!, 0) / 7, 4);
    const m = pos('month:2026-10');
    expect(m[1]).toBeCloseTo(-2.2 - 3.5, 5);
    expect(m[0]).toBeCloseTo((w[0]! + pos('summary:w20261005')[0]!) / 2, 4);
  });

  it('episodes_orbit_their_day', () => {
    const { nodes, edges } = sample();
    const { pos } = layout(nodes, edges);
    const d = Math.hypot(...pos('episode:e1').map((v, i) => v - pos('summary:d20261020')[i]!));
    expect(d).toBeGreaterThan(0.5);
    expect(d).toBeLessThan(1.6 * 1.3 + 0.01);
  });

  it('people_above_topics_below', () => {
    const { nodes, edges } = sample();
    const { pos, store } = layout(nodes, edges);
    const awa = pos('entity:awa');
    expect(awa[1]).toBeGreaterThanOrEqual(6);
    expect(awa[1]).toBeLessThanOrEqual(9);
    const topic = pos('entity:cotonou');
    expect(topic[1]).toBeGreaterThanOrEqual(-9);
    expect(topic[1]).toBeLessThanOrEqual(-6);
    // Above 0.7 × the mean of its days (2026-10-20 and 2026-10-14), within the jitter.
    const c = [spiral(1), spiral(7)];
    expect(Math.abs(awa[0]! - 0.7 * (c[0]![0]! + c[1]![0]!) / 2)).toBeLessThanOrEqual(1.5);
    expect(store.buffers.lod[store.slotOf('entity:awa')!]).toBe(LOD.DAY);
  });

  it('layout_is_stable_between_openings', () => {
    const { nodes, edges } = sample();
    const a = layout(nodes, edges);
    const b = layout([...nodes].reverse(), [...edges].reverse());
    for (const n of nodes) expect(b.pos(n.id)).toEqual(a.pos(n.id));
  });

  it('midnight_rebase_moves_one_step', () => {
    const { nodes, edges } = sample();
    const before = layout(nodes, edges);
    const after = layout(nodes, edges, '2026-10-22');
    expect(after.pos('summary:d20261021')).toEqual(spiral(1));
    expect(after.pos('summary:d20261020')).toEqual(before.pos('summary:d20261019'));
  });

  it('simulate_keeps_entities_near_anchor', () => {
    const n = 60;
    const anchors = new Float32Array(3 * n);
    const movable = new Uint8Array(n);
    const sizes = new Float32Array(n).fill(0.5);
    for (let i = 0; i < n; i++) {
      // Entities stacked on a few anchors so the collision pushes them apart.
      anchors.set([(i % 3) * 0.2, i % 2 ? 7 : -7, 0], 3 * i);
      movable[i] = i % 4 === 0 ? 0 : 1;
    }
    const positions = anchors.slice();
    const result = simulate({ positions, anchors, movable, sizes }, 150);
    let moved = 0;
    for (let i = 0; i < n; i++) {
      const p = result.subarray(3 * i, 3 * i + 3);
      const a = anchors.subarray(3 * i, 3 * i + 3);
      const d = Math.hypot(p[0]! - a[0]!, p[1]! - a[1]!, p[2]! - a[2]!);
      if (movable[i]) {
        expect(d).toBeLessThanOrEqual(MAX_DRIFT + 1e-4);
        if (d > 0.1) moved++;
      } else {
        expect(Array.from(p)).toEqual(Array.from(a));
      }
    }
    expect(moved).toBeGreaterThan(0);
  });

  it('recycled_slot_does_not_fly_in', () => {
    const store = new GraphStore({ nodes: 4, edges: 4 });
    store.applyPage({ nodes: [episode('a', TODAY), episode('b', TODAY)], edges: [] });
    const ids: (string | undefined)[] = [];
    const cur = new Float32Array(12).fill(5);
    const target = new Float32Array(12).fill(9);
    const from = new Float32Array(12);
    flightStart(store, ids, cur, target, from);
    // New nodes start at their target.
    expect(Array.from(from.subarray(0, 6))).toEqual([9, 9, 9, 9, 9, 9]);
    flightStart(store, ids, cur, target, from);
    // Known nodes fly from where they are.
    expect(Array.from(from.subarray(0, 6))).toEqual([5, 5, 5, 5, 5, 5]);
    // `a` forgotten, `c` takes its slot: `c` does not fly in from `a`'s place.
    const slot = store.slotOf('episode:a')!;
    store.applyChanged({ kinds: ['episode'], upserted: [], deleted: ['episode:a'], full: false });
    store.applyPage({ nodes: [episode('c', TODAY)], edges: [] });
    expect(store.slotOf('episode:c')).toBe(slot);
    flightStart(store, ids, cur, target, from);
    expect(Array.from(from.subarray(3 * slot, 3 * slot + 3))).toEqual([9, 9, 9]);
  });

  it('bloom_offsets_ring', () => {
    const out = new Float32Array(3 * 10);
    const center: [number, number, number] = [1, 7, -2];
    bloomOffsets(center, [{ slot: 2, weight: 5 }, { slot: 4, weight: 1 }, { slot: 7, weight: 3 }], out);
    const pts = [2, 4, 7].map((s) => Array.from(out.subarray(3 * s, 3 * s + 3)));
    for (const p of pts) {
      const r = Math.hypot(p[0]! - center[0], p[1]! - center[1], p[2]! - center[2]);
      expect(r).toBeGreaterThanOrEqual(3 - 1e-5);
      expect(r).toBeLessThanOrEqual(7 + 1e-5);
      expect(p[1]).toBeCloseTo(center[1], 5);
    }
    expect(new Set(pts.map((p) => p.map((v) => v.toFixed(3)).join())).size).toBe(3);
    expect(Math.hypot(pts[0]![0]! - center[0], pts[0]![2]! - center[2])).toBeCloseTo(3, 5);
  });
});
