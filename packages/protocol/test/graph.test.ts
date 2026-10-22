import { describe, expect, it } from 'vitest';
import { coreMethods, methods } from '../src/index';

const params = methods['memory.graph'].params;
const result = methods['memory.graph'].result;
const showMemory = coreMethods['ui.show_memory'];

describe('graph contracts (step 8)', () => {
  it('graph_params_accept_kinds_and_ids', () => {
    expect(params.safeParse({ kinds: ['summary'] }).success).toBe(true);
    expect(params.safeParse({ kinds: ['entity', 'episode', 'summary'], from: 1, to: 2, limit: 10 }).success).toBe(true);
    expect(params.safeParse({ kinds: [] }).success).toBe(false);
    expect(params.safeParse({ kinds: ['entity', 'entity'] }).success).toBe(false);
    expect(params.safeParse({ kinds: ['fact'] }).success).toBe(false);
    expect(params.safeParse({ ids: ['entity:a', 'episode:abc-1', 'summary:w-2026-41'] }).success).toBe(true);
    expect(params.safeParse({ ids: ['entity:a'], limit: 10 }).success).toBe(true);
  });

  it('graph_params_reject_ids_with_cursor', () => {
    expect(params.safeParse({ ids: ['entity:a'], cursor: 'x' }).success).toBe(false);
    expect(params.safeParse({ ids: ['entity:a'], from: 1 }).success).toBe(false);
    expect(params.safeParse({ ids: ['entity:a'], to: 1 }).success).toBe(false);
    expect(params.safeParse({ ids: ['entity:a'], minImportance: 0.5 }).success).toBe(false);
    expect(params.safeParse({ ids: ['entity:a'], kinds: ['entity'] }).success).toBe(false);
  });

  it('graph_params_reject_bad_node_id', () => {
    expect(params.safeParse({ ids: ['fact:1'] }).success).toBe(false);
    expect(params.safeParse({ ids: ['entity:'] }).success).toBe(false);
    expect(params.safeParse({ ids: [] }).success).toBe(false);
    const many = Array.from({ length: 501 }, (_, i) => `entity:e${i}`);
    expect(params.safeParse({ ids: many }).success).toBe(false);
    expect(params.safeParse({ ids: many.slice(0, 500) }).success).toBe(true);
  });

  it('graph_result_truncated_optional', () => {
    expect(result.safeParse({ nodes: [], edges: [], next: null }).success).toBe(true);
    expect(result.safeParse({ nodes: [], edges: [], next: null, truncated: true }).success).toBe(true);
    expect(result.safeParse({ nodes: [], edges: [], next: null, truncated: 'yes' }).success).toBe(false);
  });

  it('show_memory_params_strict', () => {
    const p = showMemory.params;
    expect(p.safeParse({ view: 'graph' }).success).toBe(true);
    expect(p.safeParse({ view: 'list' }).success).toBe(true);
    expect(p.safeParse({ view: 'graph', extra: 1 }).success).toBe(false);
    expect(p.safeParse({ view: 'map' }).success).toBe(false);
    expect(p.safeParse({ view: 'graph', focus: 'episode:abc-1' }).success).toBe(true);
    expect(p.safeParse({ view: 'graph', focus: 'fact:1' }).success).toBe(false);
    expect(p.safeParse({ view: 'graph', range: { from: 1, to: 2 } }).success).toBe(true);
    expect(p.safeParse({ view: 'graph', range: { from: 2, to: 2 } }).success).toBe(false);
    expect(p.safeParse({ view: 'graph', range: { from: 3, to: 2 } }).success).toBe(false);
    expect(p.safeParse({ view: 'graph', range: { from: 1, to: 2, x: 0 } }).success).toBe(false);
    expect(p.safeParse({ view: 'graph', focus: 'entity:a', range: { from: 1, to: 2 } }).success).toBe(false);
  });

  it('show_memory_result_reasons', () => {
    const r = showMemory.result;
    expect(r.safeParse({ opened: true, reason: null }).success).toBe(true);
    for (const reason of ['locked', 'cancelled', 'unavailable']) {
      expect(r.safeParse({ opened: false, reason }).success).toBe(true);
    }
    expect(r.safeParse({ opened: false, reason: 'other' }).success).toBe(false);
  });
});
