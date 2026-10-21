import type { GraphNode } from '@ifa/protocol';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { GraphSource } from './source';
import { GraphStore } from './store';

const node = (id: string, o: Partial<GraphNode> = {}): GraphNode => ({
  id,
  kind: id.slice(0, id.indexOf(':')) as GraphNode['kind'],
  subkind: id.startsWith('summary:') ? 'day' : id.startsWith('entity:') ? 'person' : 'conversation',
  label: id,
  firstAt: Date.UTC(2026, 9, 1),
  lastAt: Date.UTC(2026, 9, 1, 1),
  importance: 0.5,
  pinned: false,
  localOnly: false,
  ...o,
});

type Call = { cmd: string; args?: Record<string, unknown> };
type Params = { kinds?: string[]; cursor?: string; ids?: string[]; limit?: number; from?: number; to?: number };

/** Fake core: summaries in one page, then `pages` pages of 4 episodes; `fail` errors are thrown first, in order. */
function fakeCore(o: { pages?: number; fail?: string[] } = {}) {
  const calls: Call[] = [];
  const fail = [...(o.fail ?? [])];
  const handlers = new Map<string, (e: { payload: unknown }) => void>();
  const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>): Promise<unknown> => {
    calls.push({ cmd, args });
    if (cmd === 'graph_focus_take') return null;
    if (cmd !== 'memory_graph') return null;
    const p = args!.params as Params;
    if (fail.length > 0) throw fail.shift();
    if (p.ids) return { nodes: p.ids.map((id) => node(id)), edges: [], next: null };
    if (p.kinds?.includes('summary')) return { nodes: [node('summary:d1'), node('summary:d2')], edges: [], next: null };
    const k = p.cursor ? Number(p.cursor) : 0;
    const nodes = Array.from({ length: 4 }, (_, i) => node(`episode:p${k}n${i}`));
    return { nodes, edges: [], next: k + 1 < (o.pages ?? 10) ? String(k + 1) : null };
  });
  const listen = async (event: string, cb: (e: { payload: unknown }) => void) => {
    handlers.set(event, cb);
    return () => handlers.delete(event);
  };
  const emit = (event: string, payload: unknown = null) => handlers.get(event)!({ payload });
  return { calls, invoke, listen, emit, graphCalls: () => calls.filter((c) => c.cmd === 'memory_graph').map((c) => c.args!.params as Params) };
}

function setup(core: ReturnType<typeof fakeCore>, budget = { nodes: 100, edges: 100 }) {
  const store = new GraphStore(budget);
  const onLocked = vi.fn();
  const onFocus = vi.fn();
  const onUpdate = vi.fn();
  const source = new GraphSource({ invoke: core.invoke, listen: core.listen, store, onUpdate, onLocked, onFocus });
  return { store, source, onLocked, onFocus, onUpdate };
}

afterEach(() => vi.useRealTimers());

describe('GraphSource', () => {
  it('loads_summaries_first_then_pages', async () => {
    const core = fakeCore({ pages: 3 });
    const { store, source, onUpdate } = setup(core);
    await source.load();
    const p = core.graphCalls();
    expect(p[0]).toMatchObject({ kinds: ['summary'] });
    expect(p[1]).toMatchObject({ kinds: ['entity', 'episode'] });
    expect(p[2]!.cursor).toBe('1');
    expect(store.nodeCount).toBe(2 + 12);
    expect(onUpdate).toHaveBeenCalled();
  });

  it('loader_restarts_once_on_expired_snapshot', async () => {
    const expired = 'erreur du cerveau -32602 : snapshot_expired';
    const core = fakeCore({ pages: 2, fail: [expired] });
    const { store, source } = setup(core);
    await source.load();
    expect(store.nodeCount).toBe(2 + 8);

    const twice = fakeCore({ pages: 2, fail: [expired, expired] });
    await expect(setup(twice).source.load()).rejects.toBe(expired);
  });

  it('loader_pages_until_budget', async () => {
    const core = fakeCore({ pages: 100 });
    const { store, source } = setup(core, { nodes: 10, edges: 10 });
    await source.load();
    expect(store.nodeCount).toBe(10);
    const pages = core.graphCalls().filter((p) => !p.kinds?.includes('summary'));
    expect(pages.length).toBe(2);
    expect(pages[0]!.limit).toBe(8);
  });

  it('reload_sweeps_vanished_nodes', async () => {
    const core = fakeCore({ pages: 1 });
    const { store, source } = setup(core);
    store.applyPage({ nodes: [node('entity:gone')], edges: [] });
    await source.load();
    expect(store.slotOf('entity:gone')).toBeUndefined();
    expect(store.slotOf('episode:p0n0')).toBeDefined();
  });

  it('source_clears_store_on_locked', async () => {
    const core = fakeCore({ pages: 1 });
    const { store, source, onLocked } = setup(core);
    await source.start();
    await source.load();
    expect(store.nodeCount).toBeGreaterThan(0);
    core.emit('memory-locked');
    expect(store.nodeCount).toBe(0);
    expect(onLocked).toHaveBeenCalledOnce();
  });

  it('takes_pending_focus_and_listens_for_focus', async () => {
    const core = fakeCore();
    core.invoke.mockImplementationOnce(async () => ({ id: 'entity:awa' }));
    const { source, onFocus } = setup(core);
    await source.start();
    expect(core.invoke.mock.calls[0]![0]).toBe('graph_focus_take');
    expect(onFocus).toHaveBeenCalledWith({ id: 'entity:awa' });
    core.emit('graph-focus', { range: { from: 1, to: 2 } });
    expect(onFocus).toHaveBeenLastCalledWith({ range: { from: 1, to: 2 } });
  });

  it('changed_events_debounced_then_refetched', async () => {
    vi.useFakeTimers();
    const core = fakeCore();
    const { store, source } = setup(core);
    await source.start();
    store.applyPage({ nodes: [node('entity:a'), node('entity:b')], edges: [] });
    core.emit('memory-changed', { kinds: ['entity'], upserted: ['entity:a'], deleted: ['entity:b'], full: false });
    core.emit('memory-changed', { kinds: ['entity'], upserted: ['entity:c'], deleted: [], full: false });
    expect(store.slotOf('entity:b')).toBeUndefined();
    expect(core.graphCalls()).toEqual([]);
    expect(vi.getTimerCount()).toBe(1);
    await vi.advanceTimersByTimeAsync(250);
    expect(core.graphCalls()).toEqual([{ ids: ['entity:a', 'entity:c'] }]);
    expect(store.slotOf('entity:c')).toBeDefined();
    expect(vi.getTimerCount()).toBe(0);
  });

  it('ensure_batches_missing_ids_by_500', async () => {
    const core = fakeCore();
    const { store, source } = setup(core, { nodes: 2000, edges: 10 });
    store.applyPage({ nodes: [node('entity:have')], edges: [] });
    const ids = ['entity:have', 'month:2026-10', ...Array.from({ length: 1001 }, (_, i) => `episode:m${i}`)];
    await source.ensure(ids);
    expect(core.graphCalls().map((p) => p.ids!.length)).toEqual([500, 500, 1]);
    expect(core.graphCalls()[0]!.ids).not.toContain('entity:have');
  });

  it('keepalive_throttled_to_a_minute', async () => {
    vi.useFakeTimers();
    const core = fakeCore();
    const { source } = setup(core);
    source.keepalive();
    source.keepalive();
    vi.advanceTimersByTime(59_000);
    source.keepalive();
    vi.advanceTimersByTime(2_000);
    source.keepalive();
    expect(core.calls.filter((c) => c.cmd === 'memory_keepalive').length).toBe(2);
    expect(vi.getTimerCount()).toBe(0);
  });
});
