import { describe, expect, it } from 'vitest';
import { GraphSource } from '../source';
import { GraphStore } from '../store';
import { BenchStats, benchCore, benchParams } from './bench';

describe('bench', () => {
  it('bench_ignored_in_production', () => {
    expect(benchParams('?view=graph&bench=100x2000x90', false)).toBeNull();
    expect(benchParams('?view=graph&bench=100x2000x90', true)).toEqual({ entities: 100, episodes: 2000, days: 90 });
    for (const bad of ['?view=graph', '?bench=100x2000', '?bench=1x1x0', '?bench=150000x150000x30', '?bench=-1x2x3']) expect(benchParams(bad, true), bad).toBeNull();
  });

  it('bench_core_loads_the_whole_synthetic_memory', async () => {
    const core = benchCore({ entities: 60, episodes: 900, days: 120 });
    const store = new GraphStore({ nodes: 5_000, edges: 20_000 });
    const src = new GraphSource({ invoke: core.invoke, listen: core.listen, store, onUpdate: () => undefined, onLocked: () => undefined, onFocus: () => undefined });
    await src.start();
    await src.load();
    // Every node, plus the month clusters the store builds; every edge, across pages.
    expect(store.nodeCount).toBeGreaterThanOrEqual(core.nodes);
    expect(store.edgeCount).toBe(core.edges);
    await expect(core.invoke('memory_forget')).rejects.toThrow('bench');
  });

  it('bench_stats_skip_rests', () => {
    const s = new BenchStats();
    let t = 0;
    for (let i = 0; i < 10; i++) s.frame((t += 16));
    s.frame((t += 5_000)); // a rest between bursts
    for (let i = 0; i < 10; i++) s.frame((t += 40));
    expect(s.percentiles()).toEqual({ p50: 40, p90: 40 });
    expect(new BenchStats().percentiles()).toBeNull();
  });
});
