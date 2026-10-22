import type { GraphEdge, GraphNode, MemoryChanged } from '@ifa/protocol';
import { TYPE_INDEX, toDay } from './filters';

/** Loaded set per quality tier (spec §3: an Intel integrated GPU stays fluid at `low`). */
export const TIER_BUDGET = {
  low: { nodes: 10_000, edges: 30_000 },
  high: { nodes: 25_000, edges: 80_000 },
} as const;

/** Synthesised by the webview from the loaded week summaries: never a memory item, never sent to the brain. */
export interface MonthCluster {
  id: string; // `month:YYYY-MM`
  kind: 'month';
  label: string; // `YYYY-MM`
  firstAt: number;
  lastAt: number;
  weeks: string[];
  synthetic: true;
}
export type StoreNode = GraphNode | MonthCluster;

/** `typeIndex` of an empty slot (outside every type mask the UI builds). */
export const EMPTY_TYPE = 31;
/** `edgeKind` of an empty edge slot. */
export const EMPTY_EDGE = 255;
export const EDGE_KIND: Record<GraphEdge['kind'], number> = { fact: 0, mention: 1, co_mention: 2, summarizes: 3 };
const FLAG_PINNED = 1;
const FLAG_LOCAL_ONLY = 2;
const FLAG_SYNTHETIC = 4;
const DAY_MS = 86_400_000;
const NODE_ID = /^(entity|episode|summary):/;

const isWeek = (n: StoreNode | undefined) => n?.kind === 'summary' && n.subkind === 'week';
/** Summaries and month clusters are always kept. */
const isKept = (n: StoreNode) => n.kind === 'summary' || n.kind === 'month';
const typeOf = (n: StoreNode) => (n.kind === 'month' ? 'month' : n.subkind);
const importanceOf = (n: StoreNode) => (n.kind === 'month' ? 0.5 : n.importance);
const lodOf = (n: StoreNode) => (n.kind === 'month' ? 2 : isWeek(n) ? 1 : 0);

/** `YYYY-MM` of the Thursday of the week starting on `monday` (`YYYY-MM-DD`, or `firstAt` when the label is not a date). */
function monthOfWeek(w: GraphNode): string {
  const start = /^\d{4}-\d{2}-\d{2}$/.test(w.label) ? Date.parse(`${w.label}T00:00:00Z`) : w.firstAt;
  return new Date(start + 3 * DAY_MS).toISOString().slice(0, 7);
}

/**
 * The loaded part of the memory graph, in fixed-size typed arrays the scene reads directly (slot = instance index).
 * Bounded by its budget: summaries and month clusters are never evicted; when full, a new node replaces the least
 * important other node outside the current range. Ids deleted during the session never come back from a late page.
 */
export class GraphStore {
  readonly buffers: {
    firstDay: Float32Array;
    lastDay: Float32Array;
    typeIndex: Uint8Array;
    lod: Uint8Array;
    importance: Float32Array;
    /** bit0 pinned, bit1 localOnly, bit2 synthetic. */
    flags: Uint8Array;
    edgePairs: Uint32Array;
    edgeKind: Uint8Array;
    edgeWeight: Float32Array;
  };
  private nodes: (StoreNode | undefined)[];
  private ids = new Map<string, number>();
  private freeNodes: number[] = [];
  private edges: (GraphEdge | undefined)[];
  private edgeIds = new Map<string, number>();
  private freeEdges: number[] = [];
  private adj: Set<number>[];
  private deleted = new Set<string>();
  private range = { from: -Infinity, to: Infinity };
  private weeksDirty = false;
  /** Replacement candidates of the current apply, least important first (built on first need). */
  private victims: Partial<Record<'any' | 'outside', { list: { s: number; n: StoreNode }[]; at: number }>> | null = null;
  private nodesUsed = 0;
  private edgesUsed = 0;
  private _version = 0;

  constructor(readonly budget: { nodes: number; edges: number }) {
    const n = budget.nodes;
    const e = budget.edges;
    this.buffers = {
      firstDay: new Float32Array(n),
      lastDay: new Float32Array(n),
      typeIndex: new Uint8Array(n).fill(EMPTY_TYPE),
      lod: new Uint8Array(n),
      importance: new Float32Array(n),
      flags: new Uint8Array(n),
      edgePairs: new Uint32Array(2 * e),
      edgeKind: new Uint8Array(e).fill(EMPTY_EDGE),
      edgeWeight: new Float32Array(e),
    };
    this.nodes = new Array(n).fill(undefined);
    this.edges = new Array(e).fill(undefined);
    this.adj = Array.from({ length: n }, () => new Set());
    this.resetFree();
  }

  get nodeCount(): number {
    return this.nodesUsed;
  }
  get edgeCount(): number {
    return this.edgesUsed;
  }
  /** Bumped on every change (the scene re-uploads the buffers). */
  get version(): number {
    return this._version;
  }
  get capacity(): number {
    return this.nodes.length;
  }

  slotOf(id: string): number | undefined {
    return this.ids.get(id);
  }
  node(slot: number): StoreNode {
    return this.nodes[slot]!;
  }
  edge(slot: number): GraphEdge | undefined {
    return this.edges[slot];
  }
  /** Occupied node slots. */
  *live(): IterableIterator<number> {
    for (let s = 0; s < this.nodes.length; s++) if (this.nodes[s]) yield s;
  }

  neighbours(slot: number): Int32Array {
    const out = new Set<number>();
    for (const k of this.adj[slot] ?? []) {
      const a = this.buffers.edgePairs[2 * k]!;
      out.add(a === slot ? this.buffers.edgePairs[2 * k + 1]! : a);
    }
    return Int32Array.from(out);
  }

  /** Month → its weeks; week → the day summaries inside it; day → the episodes that started that day; else empty. */
  childrenOf(slot: number): Int32Array {
    const parent = this.nodes[slot];
    if (!parent) return new Int32Array();
    let match: (n: StoreNode) => boolean;
    if (parent.kind === 'month') {
      const weeks = new Set(parent.weeks);
      match = (n) => weeks.has(n.id);
    } else if (isWeek(parent)) {
      match = (n) => n.kind === 'summary' && n.subkind === 'day' && (n.firstAt + n.lastAt) / 2 >= parent.firstAt && (n.firstAt + n.lastAt) / 2 < parent.lastAt;
    } else if (parent.kind === 'summary') {
      match = (n) => n.kind === 'episode' && n.firstAt >= parent.firstAt && n.firstAt < parent.lastAt;
    } else {
      return new Int32Array();
    }
    const out: number[] = [];
    for (const s of this.live()) if (match(this.nodes[s]!)) out.push(s);
    out.sort((a, b) => this.nodes[a]!.firstAt - this.nodes[b]!.firstAt);
    return Int32Array.from(out);
  }

  /** A page of a snapshot load: new nodes are added (within the budget), known ones updated. */
  applyPage(p: { nodes: GraphNode[]; edges: GraphEdge[] }): void {
    this.apply(p);
  }

  /** An `ids` lookup (current state): same rules as a page. */
  applyLookup(p: { nodes: GraphNode[]; edges: GraphEdge[] }): void {
    this.apply(p);
  }

  /**
   * Applies a `memory.changed`: deletions at once (and remembered); upserted node ids, and the ends of a known
   * changed fact, are to be fetched again; `full` means reload.
   */
  applyChanged(c: MemoryChanged): { refetch: string[]; reload: boolean } {
    for (const id of c.deleted) {
      if (NODE_ID.test(id)) {
        this.deleted.add(id);
        const s = this.ids.get(id);
        if (s !== undefined) this.removeNode(s);
      } else {
        const eid = `fact:${id}`;
        this.deleted.add(eid);
        const k = this.edgeIds.get(eid);
        if (k !== undefined) this.removeEdge(k);
      }
    }
    const refetch = new Set<string>();
    for (const id of c.upserted) {
      if (NODE_ID.test(id)) {
        refetch.add(id);
        continue;
      }
      const e = this.edges[this.edgeIds.get(`fact:${id}`) ?? -1];
      if (e) {
        refetch.add(e.source);
        refetch.add(e.target);
      }
    }
    this.finish();
    return { refetch: [...refetch], reload: c.full };
  }

  /**
   * Makes `range` (ms) the current one and drops every entity and episode outside it. Returns how many were dropped.
   */
  evictOutside(range: { from: number; to: number }): number {
    this.range = { ...range };
    let n = 0;
    for (const s of [...this.live()]) {
      const node = this.nodes[s]!;
      if (!isKept(node) && !this.inRange(node)) {
        this.removeNode(s);
        n++;
      }
    }
    this.finish();
    return n;
  }

  /** Drops the loaded nodes of `kinds` overlapping `range` (all of them without one) that `seen` lacks; returns their ids. */
  sweep(seen: Set<string>, kinds: ReadonlySet<StoreNode['kind']>, range?: { from?: number; to?: number }): string[] {
    const r = { from: range?.from ?? -Infinity, to: range?.to ?? Infinity };
    const gone: string[] = [];
    for (const s of [...this.live()]) {
      const n = this.nodes[s]!;
      if (kinds.has(n.kind) && !seen.has(n.id) && n.firstAt < r.to && n.lastAt >= r.from) {
        gone.push(n.id);
        this.removeNode(s);
      }
    }
    this.finish();
    return gone;
  }

  /** Forgets everything, deleted ids included (the memory was locked). */
  clear(): void {
    for (const s of [...this.live()]) this.removeNode(s);
    this.deleted.clear();
    this.range = { from: -Infinity, to: Infinity };
    this.resetFree();
    this.weeksDirty = false;
    this._version++;
  }

  private resetFree(): void {
    // Popped from the end: slot 0 first.
    this.freeNodes = Array.from({ length: this.nodes.length }, (_, i) => this.nodes.length - 1 - i);
    this.freeEdges = Array.from({ length: this.edges.length }, (_, i) => this.edges.length - 1 - i);
  }

  private apply(p: { nodes: GraphNode[]; edges: GraphEdge[] }): void {
    this.victims = null;
    for (const n of p.nodes) if (!this.deleted.has(n.id)) this.upsertNode(n);
    this.victims = null;
    for (const e of p.edges) if (!this.deleted.has(e.id)) this.upsertEdge(e);
    this.finish();
  }

  private finish(): void {
    if (this.weeksDirty) this.rebuildMonths();
    this._version++;
  }

  private inRange(n: StoreNode): boolean {
    return n.firstAt < this.range.to && n.lastAt >= this.range.from;
  }

  private upsertNode(n: StoreNode): void {
    let s = this.ids.get(n.id);
    if (s === undefined) {
      if (this.freeNodes.length === 0 && !this.makeRoom(n)) return;
      s = this.freeNodes.pop()!;
      this.ids.set(n.id, s);
      this.nodesUsed++;
    }
    if (isWeek(n) || isWeek(this.nodes[s])) this.weeksDirty = true;
    this.nodes[s] = n;
    const b = this.buffers;
    b.firstDay[s] = toDay(n.firstAt);
    b.lastDay[s] = toDay(n.lastAt);
    b.typeIndex[s] = TYPE_INDEX[typeOf(n)] ?? EMPTY_TYPE;
    b.lod[s] = lodOf(n);
    b.importance[s] = importanceOf(n);
    b.flags[s] = n.kind === 'month' ? FLAG_SYNTHETIC : (n.pinned ? FLAG_PINNED : 0) | (n.localOnly ? FLAG_LOCAL_ONLY : 0);
  }

  /**
   * Frees a slot for `n` in a full store: the least important entity or episode outside the current range (any of
   * them for a summary or month, which must always be there), if `n` belongs there more.
   */
  private makeRoom(n: StoreNode): boolean {
    const mode = isKept(n) ? 'any' : 'outside';
    this.victims ??= {};
    let v = this.victims[mode];
    if (!v) {
      const list = [...this.live()]
        .map((s) => ({ s, n: this.nodes[s]! }))
        .filter(({ n: c }) => !isKept(c) && (mode === 'any' || !this.inRange(c)));
      list.sort((a, b) => this.buffers.importance[a.s]! - this.buffers.importance[b.s]!);
      v = this.victims[mode] = { list, at: 0 };
    }
    while (v.at < v.list.length) {
      const { s, n: victim } = v.list[v.at]!;
      // Already taken through the other list (the slot may hold a new node by now).
      if (this.nodes[s] !== victim) {
        v.at++;
        continue;
      }
      if (mode === 'outside' && !this.inRange(n) && importanceOf(n) <= importanceOf(victim)) return false;
      v.at++;
      this.removeNode(s);
      return true;
    }
    return false;
  }

  private removeNode(s: number): void {
    const n = this.nodes[s];
    if (!n) return;
    for (const k of [...this.adj[s]!]) this.removeEdge(k);
    if (isWeek(n)) this.weeksDirty = true;
    this.ids.delete(n.id);
    this.nodes[s] = undefined;
    const b = this.buffers;
    b.typeIndex[s] = EMPTY_TYPE;
    b.flags[s] = 0;
    b.importance[s] = 0;
    this.freeNodes.push(s);
    this.nodesUsed--;
  }

  private upsertEdge(e: GraphEdge): void {
    const a = this.ids.get(e.source);
    const z = this.ids.get(e.target);
    if (a === undefined || z === undefined) return;
    let k = this.edgeIds.get(e.id);
    if (k === undefined) {
      // shortcut: a full edge budget drops later (less important) edges; upgrade to weight-based replacement if needed.
      if (this.freeEdges.length === 0) return;
      k = this.freeEdges.pop()!;
      this.edgeIds.set(e.id, k);
      this.edgesUsed++;
    } else {
      this.adj[this.buffers.edgePairs[2 * k]!]!.delete(k);
      this.adj[this.buffers.edgePairs[2 * k + 1]!]!.delete(k);
    }
    this.edges[k] = e;
    this.buffers.edgePairs[2 * k] = a;
    this.buffers.edgePairs[2 * k + 1] = z;
    this.buffers.edgeKind[k] = EDGE_KIND[e.kind];
    this.buffers.edgeWeight[k] = e.weight;
    this.adj[a]!.add(k);
    this.adj[z]!.add(k);
  }

  private removeEdge(k: number): void {
    const e = this.edges[k];
    if (!e) return;
    const b = this.buffers;
    this.adj[b.edgePairs[2 * k]!]!.delete(k);
    this.adj[b.edgePairs[2 * k + 1]!]!.delete(k);
    this.edgeIds.delete(e.id);
    this.edges[k] = undefined;
    b.edgeKind[k] = EMPTY_EDGE;
    b.edgeWeight[k] = 0;
    this.freeEdges.push(k);
    this.edgesUsed--;
  }

  /** Month clusters from the loaded weeks (a week belongs to the month of its Thursday). */
  private rebuildMonths(): void {
    this.weeksDirty = false;
    const months = new Map<string, GraphNode[]>();
    for (const n of this.nodes) {
      if (n && n.kind === 'summary' && n.subkind === 'week') {
        const m = monthOfWeek(n);
        (months.get(m) ?? months.set(m, []).get(m)!).push(n);
      }
    }
    for (const s of [...this.live()]) {
      const n = this.nodes[s]!;
      if (n.kind === 'month' && !months.has(n.label)) this.removeNode(s);
    }
    this.victims = null;
    for (const [m, weeks] of months) {
      this.upsertNode({
        id: `month:${m}`,
        kind: 'month',
        label: m,
        firstAt: Math.min(...weeks.map((w) => w.firstAt)),
        lastAt: Math.max(...weeks.map((w) => w.lastAt)),
        weeks: weeks.map((w) => w.id).sort(),
        synthetic: true,
      });
    }
    this.weeksDirty = false;
  }
}
