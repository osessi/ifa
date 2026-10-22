import type { GraphEdge, GraphNode } from '@ifa/protocol';
import type { Quality, Tier } from '../quality';
import { synthGraph } from './synth';

/** What `?bench=<entities>x<episodes>x<days>` asks for. */
export interface BenchParams {
  entities: number;
  episodes: number;
  days: number;
}

const BENCH = /^(\d{1,6})x(\d{1,6})x(\d{1,5})$/;
const MAX_NODES = 200_000;

/** The dev bench's sizes from the page's query string; always `null` outside a dev build. */
export function benchParams(search: string, isDev: boolean): BenchParams | null {
  if (!isDev) return null;
  const m = BENCH.exec(new URLSearchParams(search).get('bench') ?? '');
  if (!m) return null;
  const [entities, episodes, days] = [Number(m[1]), Number(m[2]), Number(m[3])];
  if (days < 1 || entities + episodes > MAX_NODES) return null;
  return { entities, episodes, days };
}

type Invoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
type Listen = (event: string, cb: (e: { payload: unknown }) => void) => Promise<() => void>;

/**
 * A fake core for the bench: `memory_graph` pages (by importance, kinds, range, ids) over `synthGraph`, never a brain
 * and never the lock. The window's own commands (`graph_keepout`, `graph_cpu_arch`) go to `real` when it answers.
 */
export function benchCore(p: BenchParams, real?: Invoke): { invoke: Invoke; listen: Listen; nodes: number; edges: number } {
  const g = synthGraph({ ...p, seed: 8 });
  const byId = new Map(g.nodes.map((n) => [n.id, n]));
  const edgesOf = new Map<string, GraphEdge[]>();
  for (const e of g.edges) for (const id of [e.source, e.target]) (edgesOf.get(id) ?? edgesOf.set(id, []).get(id)!).push(e);
  const sorted = [...g.nodes].sort((a, b) => b.importance - a.importance || (a.id < b.id ? -1 : 1));
  // Ids already sent by the current load: an edge goes out with the page that brings its second end.
  let sent = new Set<string>();

  const page = (nodes: GraphNode[]) => {
    const ids = new Set(nodes.map((n) => n.id));
    for (const id of ids) sent.add(id);
    const edges = new Map<string, GraphEdge>();
    for (const id of ids) for (const e of edgesOf.get(id) ?? []) if (sent.has(e.source) && sent.has(e.target)) edges.set(e.id, e);
    return { nodes, edges: [...edges.values()] };
  };

  const graph = (q: { kinds?: string[]; ids?: string[]; limit?: number; cursor?: string; from?: number; to?: number }) => {
    if (q.ids) return { ...page(q.ids.flatMap((id) => byId.get(id) ?? [])), next: null };
    if (q.kinds?.includes('summary')) sent = new Set();
    const match = sorted.filter(
      (n) => (!q.kinds || q.kinds.includes(n.kind)) && (q.from === undefined || n.lastAt >= q.from) && (q.to === undefined || n.firstAt < q.to),
    );
    const at = Number(q.cursor ?? 0);
    const end = at + (q.limit ?? 2_000);
    return { ...page(match.slice(at, end)), next: end < match.length ? String(end) : null };
  };

  const invoke: Invoke = async (cmd, args) => {
    switch (cmd) {
      case 'memory_graph':
        return graph((args?.params ?? {}) as Parameters<typeof graph>[0]);
      case 'graph_keepout':
      case 'graph_cpu_arch':
        return real ? real(cmd).catch(() => null) : null;
      case 'graph_open':
        return { opened: true };
      case 'graph_focus_take':
      case 'memory_keepalive':
        return null;
      default:
        throw new Error(`bench: ${cmd} is not available`);
    }
  };
  // No core events in the bench.
  const listen: Listen = async () => () => undefined;
  return { invoke, listen, nodes: g.nodes.length, edges: g.edges.length };
}

/** A longer gap between rendered frames is a rest of the on-demand loop, not a frame time. */
const REST_MS = 250;
const KEPT_FRAMES = 600;
const NOTIFY_EVERY = 30;

/** Frame times over rendered frames only, the layout time and the quality, for the dev overlay. */
export class BenchStats {
  private ms: number[] = [];
  private last = -Infinity;
  private count = 0;
  layoutMs: number | null = null;
  quality: { q: Quality; tier: Tier } | null = null;
  /** Called every 30 rendered frames and on each layout or quality change (the overlay re-renders then). */
  onChange: (() => void) | null = null;

  frame(now: number): void {
    const dt = now - this.last;
    this.last = now;
    if (dt <= REST_MS) {
      this.ms.push(dt);
      if (this.ms.length > KEPT_FRAMES) this.ms.shift();
    }
    if (++this.count % NOTIFY_EVERY === 0) this.onChange?.();
  }

  layout(ms: number): void {
    this.layoutMs = ms;
    this.onChange?.();
  }

  setQuality(q: Quality, tier: Tier): void {
    this.quality = { q, tier };
    this.onChange?.();
  }

  /** p50 and p90 frame times (ms) of the last rendered frames; null before any. */
  percentiles(): { p50: number; p90: number } | null {
    if (this.ms.length === 0) return null;
    const s = [...this.ms].sort((a, b) => a - b);
    const at = (p: number) => s[Math.min(s.length - 1, Math.floor(p * s.length))]!;
    return { p50: at(0.5), p90: at(0.9) };
  }
}
