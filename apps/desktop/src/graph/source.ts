import { graphNodeIdSchema, type GraphEdge, type GraphNode, type MemoryChanged } from '@ifa/protocol';
import type { GraphStore, StoreNode } from './store';

type Invoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
type Listen = (event: string, cb: (e: { payload: unknown }) => void) => Promise<() => void>;
type Page = { nodes: GraphNode[]; edges: GraphEdge[]; next: string | null };
export type GraphFocus = { id: string } | { range: { from: number; to: number } };
type Range = { from?: number; to?: number };
/** Ids gone from the memory, and ids changed (`null`: possibly anything, after a full change). */
export type GraphChange = { removed: string[]; touched: string[] | null };

/** Per `memory.graph` page (the brain's default; a page also stops at its byte budget). */
const PAGE_LIMIT = 2_000;
const LOOKUP_BATCH = 500;
const CHANGED_DEBOUNCE_MS = 250;
const KEEPALIVE_EVERY_MS = 60_000;
const SUMMARIES = new Set<StoreNode['kind']>(['summary']);
const ITEMS = new Set<StoreNode['kind']>(['entity', 'episode']);

const expired = (e: unknown) => String(e).includes('snapshot_expired');

/** Stops a load that a newer one (or the lock) replaced. */
class Superseded extends Error {}

/**
 * Feeds a `GraphStore` from the core's memory commands: snapshot pages (summaries first, then entities and episodes
 * until the budget), id lookups, live `memory-changed` deltas, the lock and focus events.
 */
export class GraphSource {
  private generation = 0;
  private query: Range = {};
  private unlisten: (() => void)[] = [];
  private pending: { refetch: Set<string>; reload: boolean } = { refetch: new Set(), reload: false };
  private timer: ReturnType<typeof setTimeout> | null = null;
  private lastKeepalive = -Infinity;

  constructor(
    private readonly o: {
      invoke: Invoke;
      listen: Listen;
      store: GraphStore;
      onUpdate: () => void;
      onLocked: () => void;
      onFocus: (f: GraphFocus) => void;
      onChanged?: (c: GraphChange) => void;
    },
  ) {}

  /** Subscribes to the window's events, then takes the focus the core kept for a window just created. */
  async start(): Promise<void> {
    const on = async (event: string, cb: (payload: unknown) => void) => this.unlisten.push(await this.o.listen(event, (e) => cb(e.payload)));
    await on('memory-changed', (p) => this.changed(p as MemoryChanged));
    await on('memory-locked', () => this.locked());
    await on('graph-focus', (p) => this.o.onFocus(p as GraphFocus));
    const focus = (await this.o.invoke('graph_focus_take')) as GraphFocus | null;
    if (focus) this.o.onFocus(focus);
  }

  dispose(): void {
    for (const u of this.unlisten.splice(0)) u();
    this.cancelTimer();
    this.generation++;
  }

  /** Every summary, then entities and episodes (of `q`'s range) by importance until the budget; restarts once on an expired snapshot. */
  async load(q: Range = {}): Promise<void> {
    this.query = q;
    const gen = ++this.generation;
    try {
      await this.loadOnce(gen, q);
    } catch (e) {
      if (e instanceof Superseded) return;
      if (!expired(e)) throw e;
      try {
        await this.loadOnce(gen, q);
      } catch (e2) {
        if (!(e2 instanceof Superseded)) throw e2;
      }
    }
  }

  /** Shows a period: drops what lies outside it, then loads its entities and episodes. */
  async focusRange(range: { from: number; to: number }): Promise<void> {
    this.o.store.evictOutside(range);
    this.o.onUpdate();
    await this.load(range);
  }

  /** Looks up the ids not loaded yet (month clusters are local). */
  async ensure(ids: string[]): Promise<void> {
    await this.lookup(ids.filter((id) => this.o.store.slotOf(id) === undefined));
  }

  /** The owner is using the window: extends the unlock, at most once a minute. */
  keepalive(): void {
    const now = Date.now();
    if (now - this.lastKeepalive < KEEPALIVE_EVERY_MS) return;
    this.lastKeepalive = now;
    this.o.invoke('memory_keepalive').catch(() => {
      // Locked: the core sends `memory-locked`.
    });
  }

  private async loadOnce(gen: number, q: Range): Promise<void> {
    const { store } = this.o;
    const seen = new Set<string>();
    const pages = async (params: Record<string, unknown>, room: () => number) => {
      let cursor: string | undefined;
      do {
        const limit = Math.min(PAGE_LIMIT, room());
        if (limit <= 0) return;
        const page = (await this.o.invoke('memory_graph', { params: { ...params, limit, ...(cursor ? { cursor } : {}) } })) as Page;
        if (gen !== this.generation) throw new Superseded();
        for (const n of page.nodes) seen.add(n.id);
        store.applyPage(page);
        this.o.onUpdate();
        cursor = page.next ?? undefined;
      } while (cursor);
    };
    await pages({ kinds: ['summary'] }, () => PAGE_LIMIT);
    const gone = store.sweep(seen, SUMMARIES);
    const summaries = seen.size;
    let months = 0;
    for (const s of store.live()) if (store.node(s).kind === 'month') months++;
    const budget = store.budget.nodes - summaries - months;
    await pages({ kinds: ['entity', 'episode'], ...q }, () => budget - (seen.size - summaries));
    gone.push(...store.sweep(seen, ITEMS, q));
    this.o.onUpdate();
    if (gone.length) this.o.onChanged?.({ removed: gone, touched: [] });
  }

  private async lookup(ids: string[]): Promise<void> {
    const valid = [...new Set(ids)].filter((id) => graphNodeIdSchema.safeParse(id).success);
    const gen = this.generation;
    for (let i = 0; i < valid.length; i += LOOKUP_BATCH) {
      const page = (await this.o.invoke('memory_graph', { params: { ids: valid.slice(i, i + LOOKUP_BATCH) } })) as Page;
      if (gen !== this.generation) return;
      this.o.store.applyLookup(page);
      this.o.onUpdate();
    }
  }

  /** Deletions show at once; fetches wait until the changes settle (one timer, only while some are pending). */
  private changed(c: MemoryChanged): void {
    const r = this.o.store.applyChanged(c);
    this.o.onUpdate();
    this.o.onChanged?.({ removed: c.deleted, touched: c.full ? null : [...c.upserted, ...r.refetch] });
    for (const id of r.refetch) this.pending.refetch.add(id);
    this.pending.reload ||= r.reload;
    this.cancelTimer();
    this.timer = setTimeout(() => {
      this.timer = null;
      const { refetch, reload } = this.pending;
      this.pending = { refetch: new Set(), reload: false };
      (reload ? this.load(this.query) : this.lookup([...refetch])).catch(() => {
        // Locked or brain away: the next change or opening retries.
      });
    }, CHANGED_DEBOUNCE_MS);
  }

  private locked(): void {
    this.generation++;
    this.cancelTimer();
    this.pending = { refetch: new Set(), reload: false };
    this.o.store.clear();
    this.o.onLocked();
  }

  private cancelTimer(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
  }
}
