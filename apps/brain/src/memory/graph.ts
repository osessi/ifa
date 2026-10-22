import { randomBytes } from 'node:crypto';
import { ErrorCode, type GraphEdge, type GraphNode, type MemoryGraphParams } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { RpcError } from '../rpc/server.js';
import { effectiveImportance } from './decay.js';
import { LIVE_SUMMARY, PAGE_BYTES } from './records.js';

/** Default page; the 1 MB frame holds about this many nodes with their edges. */
export const GRAPH_DEFAULT_LIMIT = 2_000;
const DAY_MS = 86_400_000;
const LABEL_MAX = 120;

const label = (s: string) => Array.from(s.replace(/\s+/g, ' ').trim()).slice(0, LABEL_MAX).join('');
const bytes = (v: unknown) => Buffer.byteLength(JSON.stringify(v));
const byId = (a: { id: string }, b: { id: string }) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);

type Row = Record<string, any>;
type NodeKind = GraphNode['kind'];
/** Raw ids per node kind (without the `kind:` prefix). */
type IdFilter = Record<NodeKind, string[]>;
export type GraphPage = { nodes: GraphNode[]; edges: GraphEdge[]; next: string | null; truncated?: true };
type NodeQuery = { from?: number; to?: number; minImportance?: number; kinds?: NodeKind[]; only?: IdFilter };

/** ` AND <col> IN (ids)` when filtered by ids; `null` when the kind is not read at all. */
function only(q: NodeQuery, kind: NodeKind, col: string): { sql: string; args: unknown[] } | null {
  if (q.kinds && !q.kinds.includes(kind)) return null;
  if (!q.only) return { sql: '', args: [] };
  if (q.only[kind].length === 0) return null;
  return { sql: ` AND ${col} IN (SELECT value FROM json_each(?))`, args: [JSON.stringify(q.only[kind])] };
}

/**
 * The live nodes overlapping `[from, to)` with at least `minImportance` (of `kinds`, or only the ids of `only`), with their
 * effective importance at `now`, ordered by importance desc then id.
 */
function readNodes(db: Db, now: number, q: NodeQuery): GraphNode[] {
  const from = q.from ?? 0;
  const to = q.to ?? Number.MAX_SAFE_INTEGER;
  const min = q.minImportance ?? 0;
  const all = (sql: string, ...args: unknown[]) => db.raw.prepare(sql).all(...args) as Row[];
  const nodes: GraphNode[] = [];
  const push = (n: GraphNode) => {
    if (n.importance >= min) nodes.push(n);
  };
  const ent = only(q, 'entity', 'id');
  if (ent) {
    for (const r of all(
      `SELECT id, kind, name, first_seen_at AS firstAt, last_seen_at AS lastAt, importance, pinned, local_only AS localOnly,
         max(last_seen_at, coalesce(last_access_at, 0)) AS at
       FROM entities WHERE forget_at IS NULL AND first_seen_at < ? AND last_seen_at >= ?${ent.sql}`,
      to,
      from,
      ...ent.args,
    )) {
      push({
        id: `entity:${r.id}`,
        kind: 'entity',
        subkind: r.kind,
        label: label(r.name),
        firstAt: r.firstAt,
        lastAt: Math.max(r.firstAt, r.lastAt),
        importance: effectiveImportance({ kind: 'entity', importance: r.importance, pinned: r.pinned === 1, at: r.at }, now),
        pinned: r.pinned === 1,
        localOnly: r.localOnly === 1,
      });
    }
  }
  const epi = only(q, 'episode', 'id');
  if (epi) {
    for (const r of all(
      `SELECT id, source, title, ts, ended_at AS endedAt, importance, pinned, local_only AS localOnly, max(ts, coalesce(last_access_at, 0)) AS at
       FROM episodes WHERE forget_at IS NULL AND ts < ? AND ended_at >= ?${epi.sql}`,
      to,
      from,
      ...epi.args,
    )) {
      push({
        id: `episode:${r.id}`,
        kind: 'episode',
        subkind: r.source,
        label: label(r.title),
        firstAt: r.ts,
        lastAt: Math.max(r.ts, r.endedAt),
        importance: effectiveImportance({ kind: 'episode', importance: r.importance, pinned: r.pinned === 1, at: r.at }, now),
        pinned: r.pinned === 1,
        localOnly: r.localOnly === 1,
      });
    }
  }
  const sum = only(q, 'summary', 'summaries.id');
  if (sum) {
    for (const r of all(
      `SELECT id, period, period_start AS periodStart, period_end AS periodEnd, local_only AS localOnly, created_at AS createdAt
       FROM summaries WHERE ${LIVE_SUMMARY} AND period_end - CASE period WHEN 'week' THEN ${7 * DAY_MS} ELSE ${DAY_MS} END < ?
         AND period_end > ?${sum.sql}`,
      to,
      from,
      ...sum.args,
    )) {
      // shortcut: the start is the end minus 1 or 7 days (off by an hour across a DST change); fine for a timeline.
      const firstAt = r.periodEnd - (r.period === 'week' ? 7 : 1) * DAY_MS;
      push({
        id: `summary:${r.id}`,
        kind: 'summary',
        subkind: r.period,
        label: r.periodStart,
        firstAt,
        lastAt: r.periodEnd,
        importance: effectiveImportance({ kind: 'summary', importance: 0.5, pinned: false, at: r.createdAt }, now),
        pinned: false,
        localOnly: r.localOnly === 1,
      });
    }
  }
  nodes.sort((a, b) => b.importance - a.importance || byId(a, b));
  return nodes;
}

/**
 * Facts between two entities, mentions, co-mentions and summarised episodes overlapping `[from, to)` (facts only),
 * all of them or only those touching `only`. Ends are not checked for liveness: callers keep edges between live nodes.
 */
function readEdges(db: Db, q: { from?: number; to?: number; only?: IdFilter }): GraphEdge[] {
  const from = q.from ?? 0;
  const to = q.to ?? Number.MAX_SAFE_INTEGER;
  const all = (sql: string, ...args: unknown[]) => db.raw.prepare(sql).all(...args) as Row[];
  // `(a IN ids OR b IN ids)`, each list passed as one JSON argument.
  const touching = (a: [NodeKind, string], b: [NodeKind, string]) => {
    if (!q.only) return { sql: '', args: [] as unknown[] };
    const parts = [a, b].filter(([k]) => q.only![k].length > 0);
    if (parts.length === 0) return null;
    return {
      sql: ` AND (${parts.map(([, col]) => `${col} IN (SELECT value FROM json_each(?))`).join(' OR ')})`,
      args: parts.map(([k]) => JSON.stringify(q.only![k])),
    };
  };
  const edges: GraphEdge[] = [];
  const facts = touching(['entity', 'subject_id'], ['entity', 'object_entity_id']);
  if (facts) {
    for (const r of all(
      `SELECT id, subject_id AS s, object_entity_id AS o, predicate, confidence, valid_from AS validFrom, valid_to AS validTo,
         recorded_at AS recordedAt FROM facts WHERE forget_at IS NULL AND object_entity_id IS NOT NULL
         AND coalesce(valid_from, recorded_at) < ? AND coalesce(valid_to, 9e15) > ?${facts.sql}`,
      to,
      from,
      ...facts.args,
    )) {
      const firstAt = r.validFrom ?? r.recordedAt;
      edges.push({
        id: `fact:${r.id}`,
        kind: 'fact',
        source: `entity:${r.s}`,
        target: `entity:${r.o}`,
        label: r.predicate,
        weight: r.confidence,
        firstAt,
        lastAt: Math.max(firstAt, r.validTo ?? r.recordedAt),
        validFrom: r.validFrom,
        validTo: r.validTo,
        factId: r.id,
      });
    }
  }
  const mentions = touching(['episode', 'm.episode_id'], ['entity', 'm.entity_id']);
  if (mentions) {
    for (const r of all(
      `SELECT m.episode_id AS e, m.entity_id AS n, m.count, x.ts FROM episode_entities m JOIN episodes x ON x.id = m.episode_id WHERE 1${mentions.sql}`,
      ...mentions.args,
    )) {
      edges.push({ id: `mention:${r.e}:${r.n}`, kind: 'mention', source: `episode:${r.e}`, target: `entity:${r.n}`, label: null, weight: r.count, firstAt: r.ts, lastAt: r.ts, validFrom: null, validTo: null, factId: null });
    }
  }
  const co = touching(['entity', 'a_id'], ['entity', 'b_id']);
  if (co) {
    for (const r of all(
      `SELECT a_id AS a, b_id AS b, weight, first_at AS firstAt, last_at AS lastAt FROM edges WHERE kind = 'co_mention'${co.sql}`,
      ...co.args,
    )) {
      edges.push({ id: `co_mention:${r.a}:${r.b}`, kind: 'co_mention', source: `entity:${r.a}`, target: `entity:${r.b}`, label: null, weight: r.weight, firstAt: r.firstAt, lastAt: Math.max(r.firstAt, r.lastAt), validFrom: null, validTo: null, factId: null });
    }
  }
  const summarized = touching(['summary', 'm.summary_id'], ['episode', 'm.episode_id']);
  if (summarized) {
    for (const r of all(
      `SELECT m.summary_id AS s, m.episode_id AS e, x.ts FROM summary_episodes m JOIN episodes x ON x.id = m.episode_id WHERE 1${summarized.sql}`,
      ...summarized.args,
    )) {
      edges.push({ id: `summarizes:${r.s}:${r.e}`, kind: 'summarizes', source: `summary:${r.s}`, target: `episode:${r.e}`, label: null, weight: 1, firstAt: r.ts, lastAt: r.ts, validFrom: null, validTo: null, factId: null });
    }
  }
  return edges;
}

/** `kind:raw` graph ids grouped by kind, raw part only. */
function splitIds(ids: Iterable<string>): IdFilter {
  const out: IdFilter = { entity: [], episode: [], summary: [] };
  for (const id of ids) {
    const at = id.indexOf(':');
    const kind = id.slice(0, at) as NodeKind;
    if (kind in out) out[kind].push(id.slice(at + 1));
  }
  return out;
}

/** A frozen projection: the ordered nodes and, per node, the edges whose other end ranks no later. */
interface Snapshot {
  nodes: GraphNode[];
  /** `own[i]`: edges of node `i` to nodes `0..i`, sent with node `i`. */
  own: GraphEdge[][];
  usedAt: number;
}

/**
 * The memory as a graph for the UI (step 8): entities, episodes and summaries as nodes, with their time span and
 * effective importance; facts between two entities, mentions, co-mentions and summarised episodes as edges
 * (literal-valued facts are not edges: `memory.get` shows them).
 *
 * A first page (no cursor) freezes the filtered, ordered projection (decay at that moment) as a snapshot; later
 * pages read it, so nothing shifts between pages and page *k* carries every edge between its nodes and those of
 * pages <= *k*. Pages stop at `limit` nodes or at the frame budget; a node whose edges alone overflow the budget
 * continues on the next page (edge offset in the cursor). Snapshots live `ttlMs` after their last page, at most
 * `max` at once; `invalidate()` (any forget) drops them all, so a forgotten node never comes back from a late page.
 */
export class GraphSnapshots {
  private readonly snaps = new Map<string, Snapshot>();
  private readonly ttlMs: number;
  private readonly max: number;

  constructor(private readonly o: { now: () => number; ttlMs?: number; max?: number }) {
    this.ttlMs = o.ttlMs ?? 120_000;
    this.max = o.max ?? 2;
  }

  invalidate(): void {
    this.snaps.clear();
  }

  page(db: Db, q: MemoryGraphParams): GraphPage {
    const now = this.o.now();
    for (const [id, s] of this.snaps) if (now - s.usedAt > this.ttlMs) this.snaps.delete(id);
    let id: string;
    let o = 0;
    let e = 0;
    if (q.cursor) {
      ({ s: id, o, e } = decodeCursor(q.cursor));
    } else {
      id = randomBytes(12).toString('base64url');
      this.snaps.set(id, this.build(db, q, now));
      for (const old of this.snaps.keys()) if (this.snaps.size > this.max) this.snaps.delete(old);
    }
    const snap = this.snaps.get(id);
    if (!snap) throw expired();
    if (q.cursor && (o >= snap.nodes.length || (e > 0 && e >= snap.own[o]!.length))) throw new RpcError(ErrorCode.InvalidParams, 'invalid cursor');
    // Least recently used last out.
    this.snaps.delete(id);
    snap.usedAt = now;
    this.snaps.set(id, snap);

    const limit = q.limit ?? GRAPH_DEFAULT_LIMIT;
    const nodes: GraphNode[] = [];
    const edges: GraphEdge[] = [];
    let size = 0;
    while (o < snap.nodes.length && nodes.length < limit) {
      const node = snap.nodes[o]!;
      const own = snap.own[o]!;
      const nodeCost = e === 0 ? bytes(node) : 0;
      const costs = own.slice(e).map(bytes);
      const cost = nodeCost + costs.reduce((t, c) => t + c, 0);
      if (size + cost <= PAGE_BYTES) {
        size += cost;
        if (e === 0) nodes.push(node);
        edges.push(...own.slice(e));
        o++;
        e = 0;
        continue;
      }
      if (nodes.length > 0 || edges.length > 0) break;
      // Alone, this node's edges overflow the frame: as many as fit, the rest on the next page.
      size = nodeCost;
      if (e === 0) nodes.push(node);
      let k = 0;
      while (k < costs.length && (k === 0 || size + costs[k]! <= PAGE_BYTES)) size += costs[k++]!;
      edges.push(...own.slice(e, e + k));
      e += k;
      if (e >= own.length) {
        o++;
        e = 0;
      }
      break;
    }
    edges.sort(byId);
    if (o >= snap.nodes.length) {
      this.snaps.delete(id);
      return { nodes, edges, next: null };
    }
    return { nodes, edges, next: encodeCursor(id, o, e) };
  }

  /** The requested live nodes (current state) and their edges to any live node, heaviest first, within the budget. */
  lookup(db: Db, ids: string[]): GraphPage {
    const now = this.o.now();
    const nodes = readNodes(db, now, { only: splitIds(ids) });
    const asked = new Set(nodes.map((n) => n.id));
    const incident = readEdges(db, { only: splitIds(asked) });
    const others = new Set<string>();
    for (const e of incident) for (const end of [e.source, e.target]) if (!asked.has(end)) others.add(end);
    const live = new Set([...asked, ...readNodes(db, now, { only: splitIds(others) }).map((n) => n.id)]);
    const kept = incident.filter((e) => live.has(e.source) && live.has(e.target));
    kept.sort((a, b) => b.weight - a.weight || byId(a, b));

    let size = bytes(nodes);
    const edges: GraphEdge[] = [];
    for (const e of kept) {
      const cost = bytes(e) + 1;
      if (size + cost > PAGE_BYTES) return { nodes, edges, next: null, truncated: true };
      size += cost;
      edges.push(e);
    }
    return { nodes, edges, next: null };
  }

  private build(db: Db, q: MemoryGraphParams, now: number): Snapshot {
    const nodes = readNodes(db, now, q);
    const rank = new Map(nodes.map((n, i) => [n.id, i]));
    const own: GraphEdge[][] = nodes.map(() => []);
    for (const e of readEdges(db, q)) {
      const a = rank.get(e.source);
      const b = rank.get(e.target);
      if (a !== undefined && b !== undefined) own[Math.max(a, b)]!.push(e);
    }
    for (const list of own) list.sort(byId);
    return { nodes, own, usedAt: now };
  }
}

function decodeCursor(cursor: string): { s: string; o: number; e: number } {
  try {
    const c = JSON.parse(Buffer.from(cursor, 'base64url').toString('utf8')) as { s?: unknown; o?: unknown; e?: unknown };
    const e = c.e ?? 0;
    if (typeof c.s === 'string' && Number.isInteger(c.o) && (c.o as number) >= 0 && Number.isInteger(e) && (e as number) >= 0) {
      return { s: c.s, o: c.o as number, e: e as number };
    }
  } catch {
    // Falls through to the error.
  }
  throw new RpcError(ErrorCode.InvalidParams, 'invalid cursor');
}

const encodeCursor = (s: string, o: number, e: number) => Buffer.from(JSON.stringify(e > 0 ? { s, o, e } : { s, o })).toString('base64url');
const expired = () => new RpcError(ErrorCode.InvalidParams, 'snapshot_expired');
