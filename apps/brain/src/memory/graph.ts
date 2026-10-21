import { ErrorCode, type GraphEdge, type GraphNode, type MemoryGraphParams } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { RpcError } from '../rpc/server.js';
import { effectiveImportance } from './decay.js';
import { PAGE_BYTES } from './records.js';

/** Default page; the 1 MB frame holds about this many nodes with their edges. */
export const GRAPH_DEFAULT_LIMIT = 2_000;
const DAY_MS = 86_400_000;
const LABEL_MAX = 120;

const label = (s: string) => Array.from(s.replace(/\s+/g, ' ').trim()).slice(0, LABEL_MAX).join('');
const bytes = (v: unknown) => Buffer.byteLength(JSON.stringify(v));

function decodeCursor(cursor: string): number {
  try {
    const c = JSON.parse(Buffer.from(cursor, 'base64url').toString('utf8')) as { o?: unknown };
    if (Number.isInteger(c.o) && (c.o as number) >= 0) return c.o as number;
  } catch {
    // Falls through to the error.
  }
  throw new RpcError(ErrorCode.InvalidParams, 'invalid cursor');
}

type Row = Record<string, any>;

/**
 * The memory as a graph for the UI (step 8): entities, episodes and summaries as nodes, with their time span and
 * effective importance; facts between two entities, mentions, co-mentions and summarised episodes as edges
 * (literal-valued facts are not edges: `memory.get` shows them). Filtered by range overlap and `minImportance`,
 * ordered by effective importance then id, edges only between the nodes of the page. Pages stop at `limit` nodes
 * or at the frame budget, with an offset cursor.
 * shortcut: the cursor is an offset into the order of the moment; decay between two calls may shift a node across
 * a page boundary. Use a snapshot key if step 8 needs exact paging.
 */
export function projectGraph(db: Db, q: MemoryGraphParams, now: number): { nodes: GraphNode[]; edges: GraphEdge[]; next: string | null } {
  const from = q.from ?? 0;
  const to = q.to ?? Number.MAX_SAFE_INTEGER;
  const min = q.minImportance ?? 0;
  const all = (sql: string, ...args: unknown[]) => db.raw.prepare(sql).all(...args) as Row[];

  const nodes: GraphNode[] = [];
  const push = (n: GraphNode) => {
    if (n.importance >= min) nodes.push(n);
  };
  for (const r of all(
    `SELECT id, kind, name, first_seen_at AS firstAt, last_seen_at AS lastAt, importance, pinned, local_only AS localOnly,
       max(last_seen_at, coalesce(last_access_at, 0)) AS at
     FROM entities WHERE forget_at IS NULL AND first_seen_at < ? AND last_seen_at >= ?`,
    to,
    from,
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
  for (const r of all(
    `SELECT id, source, title, ts, ended_at AS endedAt, importance, pinned, local_only AS localOnly, max(ts, coalesce(last_access_at, 0)) AS at
     FROM episodes WHERE forget_at IS NULL AND ts < ? AND ended_at >= ?`,
    to,
    from,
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
  for (const r of all(
    `SELECT id, period, period_start AS periodStart, period_end AS periodEnd, local_only AS localOnly, created_at AS createdAt
     FROM summaries WHERE suppressed = 0 AND content != '' AND period_end - CASE period WHEN 'week' THEN ${7 * DAY_MS} ELSE ${DAY_MS} END < ?
       AND period_end > ?`,
    to,
    from,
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
  nodes.sort((a, b) => b.importance - a.importance || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));

  const offset = q.cursor ? decodeCursor(q.cursor) : 0;
  const limit = q.limit ?? GRAPH_DEFAULT_LIMIT;
  const candidates = nodes.slice(offset, offset + limit);
  const inPage = new Set(candidates.map((n) => n.id));

  // Every edge between candidates, then nodes taken in order while their edges to taken nodes fit the budget.
  const edges: GraphEdge[] = [];
  const edge = (e: GraphEdge) => {
    if (inPage.has(e.source) && inPage.has(e.target)) edges.push(e);
  };
  for (const r of all(
    `SELECT id, subject_id AS s, object_entity_id AS o, predicate, confidence, valid_from AS validFrom, valid_to AS validTo,
       recorded_at AS recordedAt FROM facts WHERE forget_at IS NULL AND object_entity_id IS NOT NULL
       AND coalesce(valid_from, recorded_at) < ? AND coalesce(valid_to, 9e15) > ?`,
    to,
    from,
  )) {
    const firstAt = r.validFrom ?? r.recordedAt;
    edge({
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
  for (const r of all('SELECT m.episode_id AS e, m.entity_id AS n, m.count, x.ts FROM episode_entities m JOIN episodes x ON x.id = m.episode_id')) {
    edge({ id: `mention:${r.e}:${r.n}`, kind: 'mention', source: `episode:${r.e}`, target: `entity:${r.n}`, label: null, weight: r.count, firstAt: r.ts, lastAt: r.ts, validFrom: null, validTo: null, factId: null });
  }
  for (const r of all("SELECT a_id AS a, b_id AS b, weight, first_at AS firstAt, last_at AS lastAt FROM edges WHERE kind = 'co_mention'")) {
    edge({ id: `co_mention:${r.a}:${r.b}`, kind: 'co_mention', source: `entity:${r.a}`, target: `entity:${r.b}`, label: null, weight: r.weight, firstAt: r.firstAt, lastAt: Math.max(r.firstAt, r.lastAt), validFrom: null, validTo: null, factId: null });
  }
  for (const r of all('SELECT m.summary_id AS s, m.episode_id AS e, x.ts FROM summary_episodes m JOIN episodes x ON x.id = m.episode_id')) {
    edge({ id: `summarizes:${r.s}:${r.e}`, kind: 'summarizes', source: `summary:${r.s}`, target: `episode:${r.e}`, label: null, weight: 1, firstAt: r.ts, lastAt: r.ts, validFrom: null, validTo: null, factId: null });
  }
  const byNode = new Map<string, GraphEdge[]>();
  for (const e of edges) {
    for (const id of new Set([e.source, e.target])) {
      const list = byNode.get(id);
      if (list) list.push(e);
      else byNode.set(id, [e]);
    }
  }

  const taken = new Set<string>();
  const pageNodes: GraphNode[] = [];
  const pageEdges: GraphEdge[] = [];
  let size = 0;
  for (const n of candidates) {
    const own = (byNode.get(n.id) ?? []).filter((e) => (e.source === n.id ? taken.has(e.target) : taken.has(e.source)) || e.source === e.target);
    const cost = bytes(n) + own.reduce((t, e) => t + bytes(e), 0);
    if (size + cost > PAGE_BYTES && pageNodes.length > 0) break;
    size += cost;
    taken.add(n.id);
    pageNodes.push(n);
    pageEdges.push(...own);
  }
  pageEdges.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  const end = offset + pageNodes.length;
  return { nodes: pageNodes, edges: pageEdges, next: end < nodes.length ? Buffer.from(JSON.stringify({ o: end })).toString('base64url') : null };
}
