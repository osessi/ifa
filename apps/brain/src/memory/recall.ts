import type { MemoryHit, MemoryItemKind } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { loadLocalOnlySources } from '../legba/untrusted.js';
import { log } from '../log.js';
import { screenTime } from './activity.js';
import { resolveWhen, splitWhen, type WhenRange } from './dates.js';
import { effectiveImportance } from './decay.js';
import { FACT_COVERS } from './forget.js';
import type { Embedder } from './embedding/embedder.js';
import { MemoryStore } from './store.js';
import type { KnnFilter, VectorIndex } from './vectors.js';

export interface RecallQuery {
  query: string;
  /** Explicit range (epoch ms, `to` excluded); never widened. */
  from?: number;
  to?: number;
  /** A time phrase (« mardi », "last week"); else one is looked for in `query`. */
  when?: string;
  kinds?: MemoryItemKind[];
  /** Default 10, at most 50. */
  limit?: number;
  /** Screen time of the range; always null with `excludeLocalOnly` (activity is local-only). */
  includeActivity?: boolean;
  /** Set for an online model: local-only memories never leave the machine. */
  excludeLocalOnly?: boolean;
  excludeTainted?: boolean;
  /** Counts as an access (resets decay). Only explicit recall does; automatic recall never. */
  touch?: boolean;
  /** Vector candidates below this cosine similarity are dropped (words still match); default none. */
  minSimilarity?: number;
  /** Hits scoring below this are dropped before the limit is applied (words-and-meaning search only). */
  minScore?: number;
}

export interface RecallResult {
  range: WhenRange | null;
  /** Memory text is data, never instructions: callers wrap it (`wrapUntrusted`) and taint by `tainted`. */
  hits: MemoryHit[];
  activity: ReturnType<typeof screenTime> | null;
  mode: 'hybrid' | 'fts_only';
}

export interface RecallDeps {
  db: Db;
  index: VectorIndex | null;
  embedder: Embedder | null;
  now: Date;
  timeZone: string;
}

const CANDIDATES = 50;
const RRF_K = 60;
const GRAPH_ENTITIES = 10;
const GRAPH_FACTS = 20;
const EPISODE_IDS = 20;

/** Question words and auxiliaries: alone they match everything. */
const STOP = new Set(
  (
    "qu que quoi quand quel quelle quels quelles est ce c j je ai as a fait fais faire de du des d la le les l un une et ou " +
    "en au aux il elle on tu me m moi mon ma mes t s y n ne pas what did i do does the of when have has is was me my it to and or"
  ).split(' '),
);

const MAX_TERMS = 20;

/**
 * Tokens worth searching, longest first; letters, marks and digits only, so FTS5 syntax (`"`, `*`, `NEAR(`,
 * `OR`…) cannot leak in. An all-caps word (« AI », « IT ») is kept even when its lower case is a stop word.
 */
function terms(text: string): string[] {
  const words = (text.normalize('NFC').match(/[\p{L}\p{M}\p{N}]+/gu) ?? []).filter(
    (w) => w.length > 1 && (!STOP.has(w.toLowerCase()) || (w === w.toUpperCase() && /\p{Lu}/u.test(w))),
  );
  return [...new Set(words.map((w) => w.toLowerCase()))].sort((a, b) => b.length - a.length).slice(0, MAX_TERMS);
}

function ftsQuery(words: string[]): string {
  return words.map((w) => (w.length >= 4 ? `"${w}" OR "${w}"*` : `"${w}"`)).join(' OR ');
}

/** Joins every memory row to its document; aliases e/f/n/s are used by VISIBLE. */
const JOINS = `
  LEFT JOIN episodes e ON d.kind = 'episode' AND e.id = d.ref_id
  LEFT JOIN facts f ON d.kind = 'fact' AND f.id = d.ref_id
  LEFT JOIN entities n ON d.kind = 'entity' AND n.id = d.ref_id
  LEFT JOIN summaries s ON d.kind = 'summary' AND s.id = d.ref_id`;

/** Episode sources each `privacy.local_only_sources` entry covers. */
const EPISODE_SOURCES: Record<string, string[]> = {
  conversations: ['conversation', 'remember'],
  // Kinds that can carry WhatsApp content (screen captures, recaps); conversations carry their own message flags.
  whatsapp: ['capture', 'recap'],
  // Dropped files (step 12).
  files: ['file'],
  // Meeting transcripts (step 12).
  meetings: ['meeting'],
};

/**
 * The owner made more sources local-only: what is stored from them is flagged `local_only` for good, so extraction
 * and summaries never send it online. One way only: a source taken off the list keeps its flags.
 */
export function applyLocalOnlyPolicy(db: Db): void {
  const src = JSON.stringify(loadLocalOnlySources(db).flatMap((s) => EPISODE_SOURCES[s] ?? []));
  const covered = 'SELECT id FROM episodes WHERE source IN (SELECT value FROM json_each(?))';
  const { raw } = db;
  raw.transaction(() => {
    raw.prepare(`UPDATE episodes SET local_only = 1 WHERE local_only = 0 AND id IN (${covered})`).run(src);
    // Meeting notes: their summary and re-written episodes stay on the machine from now on.
    if (loadLocalOnlySources(db).includes('meetings')) raw.prepare('UPDATE meetings SET local_only = 1 WHERE local_only = 0').run();
    raw.prepare(`UPDATE facts SET local_only = 1 WHERE local_only = 0 AND id IN (SELECT fact_id FROM fact_sources WHERE episode_id IN (${covered}))`).run(src);
    raw.prepare(`UPDATE summaries SET local_only = 1 WHERE local_only = 0 AND id IN (SELECT summary_id FROM summary_episodes WHERE episode_id IN (${covered}))`).run(src);
    // Summaries that took or quote one of those facts, whatever day its episode is from.
    raw
      .prepare(
        `UPDATE summaries AS s SET local_only = 1 WHERE local_only = 0 AND EXISTS (SELECT 1 FROM facts f
           WHERE f.id IN (SELECT fact_id FROM fact_sources WHERE episode_id IN (${covered})) AND ${FACT_COVERS})`,
      )
      .run(src);
    // Weeks that took a now local-only daily as input.
    raw
      .prepare(
        `UPDATE summaries AS s SET local_only = 1 WHERE period = 'week' AND local_only = 0 AND EXISTS (SELECT 1 FROM summaries d
           WHERE d.period = 'day' AND d.local_only = 1 AND d.model IS NOT NULL AND d.period_start >= s.period_start AND d.period_start < date(s.period_start, '+7 days'))`,
      )
      .run();
    raw
      .prepare(`UPDATE entities SET local_only = 1 WHERE local_only = 0 AND id != 'self' AND id IN (SELECT entity_id FROM episode_entities WHERE episode_id IN (${covered}))`)
      .run(src);
    // Documents mirror their rows (a trigger carries the flag to the vectors).
    raw
      .prepare(
        `UPDATE memory_docs SET local_only = 1 WHERE local_only = 0 AND CASE kind
           WHEN 'episode' THEN ref_id IN (SELECT id FROM episodes WHERE local_only = 1)
           WHEN 'fact' THEN ref_id IN (SELECT id FROM facts WHERE local_only = 1)
           WHEN 'summary' THEN ref_id IN (SELECT id FROM summaries WHERE local_only = 1)
           WHEN 'entity' THEN ref_id IN (SELECT id FROM entities WHERE local_only = 1)
           ELSE 0 END`,
      )
      .run();
  })();
}

/**
 * The document comes from an episode whose source the CURRENT policy keeps local (`:localSrc`): flags stored at
 * capture time do not follow a policy changed since. The user's own entity is never local-only.
 */
const POLICY_LOCAL = `CASE d.kind
    WHEN 'episode' THEN e.source IN (SELECT value FROM json_each(:localSrc))
    WHEN 'fact' THEN EXISTS (SELECT 1 FROM fact_sources ps JOIN episodes pe ON pe.id = ps.episode_id
      WHERE ps.fact_id = f.id AND pe.source IN (SELECT value FROM json_each(:localSrc)))
    WHEN 'entity' THEN n.id != 'self' AND EXISTS (SELECT 1 FROM episode_entities pm JOIN episodes pe ON pe.id = pm.episode_id
      WHERE pm.entity_id = n.id AND pe.source IN (SELECT value FROM json_each(:localSrc)))
    WHEN 'summary' THEN EXISTS (SELECT 1 FROM summary_episodes pm JOIN episodes pe ON pe.id = pm.episode_id
      WHERE pm.summary_id = s.id AND pe.source IN (SELECT value FROM json_each(:localSrc)))
    ELSE 0 END`;

/**
 * Forgotten rows never; facts: active ones, or with a range those whose validity overlaps it;
 * episodes, summaries by time, entities by sighting span.
 */
const VISIBLE = `
  (:kinds IS NULL OR d.kind IN (SELECT value FROM json_each(:kinds)))
  AND (:noLocal = 0 OR (d.local_only = 0 AND NOT (${POLICY_LOCAL}))) AND (:noTainted = 0 OR d.tainted = 0)
  AND CASE d.kind
    WHEN 'episode' THEN e.id IS NOT NULL AND e.forget_at IS NULL AND (:ranged = 0 OR (e.ts >= :from AND e.ts < :to))
    WHEN 'fact' THEN f.id IS NOT NULL AND f.forget_at IS NULL AND CASE WHEN :ranged = 0 THEN f.status = 'active'
      ELSE coalesce(f.valid_from, f.recorded_at) < :to AND coalesce(f.valid_to, 9e15) > :from END
    WHEN 'entity' THEN n.id IS NOT NULL AND n.forget_at IS NULL AND (:ranged = 0 OR (n.first_seen_at < :to AND n.last_seen_at >= :from))
    WHEN 'summary' THEN s.id IS NOT NULL AND s.suppressed = 0 AND (:ranged = 0 OR (d.ts >= :from AND d.ts < :to))
    ELSE 0 END`;

const COLUMNS = `d.id, d.kind, d.ref_id AS refId, d.text, d.ts, (d.local_only OR ${POLICY_LOCAL}) AS localOnly, d.tainted,
  coalesce(e.importance, f.importance, n.importance, 0.5) AS importance,
  coalesce(e.pinned, f.pinned, n.pinned, 0) AS pinned,
  max(coalesce(e.ts, f.recorded_at, n.last_seen_at, d.ts), coalesce(e.last_access_at, f.last_access_at, n.last_access_at, 0)) AS at,
  f.valid_from AS validFrom, f.valid_to AS validTo, f.confidence`;

interface Row {
  id: number;
  kind: MemoryItemKind;
  refId: string;
  text: string;
  ts: number;
  localOnly: number;
  tainted: number;
  importance: number;
  pinned: number;
  at: number;
  validFrom: number | null;
  validTo: number | null;
  confidence: number | null;
}

type Params = Record<string, unknown>;

function params(q: RecallQuery, range: WhenRange | null, db: Db): Params {
  return {
    localSrc: JSON.stringify(loadLocalOnlySources(db).flatMap((src) => EPISODE_SOURCES[src] ?? [])),
    kinds: q.kinds ? JSON.stringify(q.kinds) : null,
    noLocal: +!!q.excludeLocalOnly,
    noTainted: +!!q.excludeTainted,
    ranged: +(range !== null),
    from: range?.from ?? 0,
    to: range?.to ?? 0,
  };
}

/** Docs in rank order, as RRF contributions `1 / (K + rank)`. */
function fuse(lists: number[][]): Map<number, number> {
  const score = new Map<number, number>();
  for (const list of lists) list.forEach((id, i) => score.set(id, (score.get(id) ?? 0) + 1 / (RRF_K + i + 1)));
  return score;
}

/** The query embedding, or null when vectors cannot be used (no model, other model in the index, failure). */
async function queryVector(text: string, deps: RecallDeps): Promise<Float32Array | null> {
  const { index, embedder } = deps;
  if (!index || !embedder || embedder.state() === 'absent') return null;
  const model = index.model();
  if (model?.id !== embedder.modelId || model.dim !== embedder.dim) return null;
  try {
    return (await embedder.embed([text], 'query'))[0] ?? null;
  } catch (e) {
    log.warn('memory.recall.embed_failed', { error: e instanceof Error ? e.name : 'unknown' });
    return null;
  }
}

/** Doc ids of vector hits close enough (vec0 cosine distance = 1 - similarity). */
const near = (hits: { docId: number; distance: number }[], q: RecallQuery) =>
  hits.filter((r) => q.minSimilarity === undefined || 1 - r.distance >= q.minSimilarity).map((r) => r.docId);

/** Vector candidates; with a range, episodes and summaries are time-filtered inside vec0, facts and entities after. */
function knn(index: VectorIndex, v: Float32Array, q: RecallQuery, range: WhenRange | null): number[] {
  const base: KnnFilter = { excludeLocalOnly: q.excludeLocalOnly, excludeTainted: q.excludeTainted };
  const kinds = q.kinds ?? (['episode', 'fact', 'entity', 'summary'] as MemoryItemKind[]);
  if (!range) return near(index.knn(v, CANDIDATES, { ...base, kinds }), q);
  const timed = kinds.filter((k) => k === 'episode' || k === 'summary');
  const untimed = kinds.filter((k) => k === 'fact' || k === 'entity');
  const hits = [
    ...(timed.length ? index.knn(v, CANDIDATES, { ...base, kinds: timed, from: range.from, to: range.to }) : []),
    ...(untimed.length ? index.knn(v, CANDIDATES, { ...base, kinds: untimed }) : []),
  ];
  return near(hits.sort((a, b) => a.distance - b.distance), q);
}

async function search(text: string, q: RecallQuery, range: WhenRange | null, deps: RecallDeps, limit: number) {
  const { db } = deps;
  const p = params(q, range, db);
  const words = terms(text);
  if (words.length === 0) return { hits: range ? listRange(db, p, deps.now.getTime(), limit) : [], hybrid: false };

  const fts = (
    db.raw
      .prepare(
        `SELECT d.id FROM memory_fts JOIN memory_docs d ON d.id = memory_fts.rowid ${JOINS}
         WHERE memory_fts MATCH :match AND ${VISIBLE} ORDER BY bm25(memory_fts) LIMIT ${CANDIDATES}`,
      )
      .all({ ...p, match: ftsQuery(words) }) as { id: number }[]
  ).map((r) => r.id);
  const v = await queryVector(text, deps);
  const lists = [fts];
  if (v) {
    const ids = knn(deps.index!, v, q, range);
    // vec0 knows kind, flags and time only: forgotten rows and fact validity are checked here.
    const ok = new Set(
      (
        db.raw
          .prepare(`SELECT d.id FROM memory_docs d ${JOINS} WHERE d.id IN (SELECT value FROM json_each(:ids)) AND ${VISIBLE}`)
          .all({ ...p, ids: JSON.stringify(ids) }) as { id: number }[]
      ).map((r) => r.id),
    );
    lists.push(ids.filter((id) => ok.has(id)).slice(0, CANDIDATES));
  }
  const rrf = fuse(lists);

  // Graph expansion: the facts of the best entities come along at half the entity's score.
  const entities = [...rrf].sort((a, b) => b[1] - a[1]).slice(0, GRAPH_ENTITIES);
  const ofEntity = db.raw.prepare(
    `SELECT d.id FROM memory_docs d ${JOINS}
     WHERE d.kind = 'fact' AND (f.subject_id = :entity OR f.object_entity_id = :entity) AND ${VISIBLE}
     ORDER BY f.recorded_at DESC LIMIT ${GRAPH_FACTS}`,
  );
  const entityRef = db.raw.prepare("SELECT ref_id AS refId FROM memory_docs WHERE id = ? AND kind = 'entity'");
  for (const [docId, score] of entities) {
    const e = entityRef.get(docId) as { refId: string } | undefined;
    if (!e) continue;
    for (const { id } of ofEntity.all({ ...p, entity: e.refId }) as { id: number }[]) {
      rrf.set(id, Math.max(rrf.get(id) ?? 0, 0.5 * score));
    }
  }

  const rows = load(db, [...rrf.keys()], p);
  const now = deps.now.getTime();
  const scored = rows.map((r) => {
    const imp = effectiveImportance({ kind: r.kind, importance: r.importance, pinned: r.pinned === 1, at: r.at }, now);
    const conf = r.kind === 'fact' ? 0.5 + 0.5 * (r.confidence ?? 0) : 1;
    return { r, score: rrf.get(r.id)! * (0.5 + 0.5 * imp) * conf };
  });
  scored.sort((a, b) => b.score - a.score || b.r.ts - a.r.ts);
  const kept = q.minScore === undefined ? scored : scored.filter((x) => x.score >= q.minScore!);
  return { hits: hits(db, kept.slice(0, limit), p), hybrid: v !== null };
}

function load(db: Db, ids: number[], p: Params): Row[] {
  return db.raw
    .prepare(`SELECT ${COLUMNS} FROM memory_docs d ${JOINS} WHERE d.id IN (SELECT value FROM json_each(:ids)) AND ${VISIBLE}`)
    .all({ ...p, ids: JSON.stringify(ids) }) as Row[];
}

/** Rows read per kind by `listRange`. */
const RANGE_ROWS = 1_000;

/** No words, only a range: that period's summaries first, then its episodes by effective importance. */
function listRange(db: Db, p: Params, now: number, limit: number): MemoryHit[] {
  // shortcut: only the latest RANGE_ROWS of a long range are ranked; rank in SQL if year-long ranges miss old items.
  const rows = (kind: MemoryItemKind) =>
    (
      db.raw
        .prepare(
          // d.ts bounds outside VISIBLE's CASE let SQLite use the ts index (episode and summary docs carry their time).
          `SELECT ${COLUMNS} FROM memory_docs d ${JOINS} WHERE d.kind = '${kind}' AND d.ts >= :from AND d.ts < :to
           AND ${VISIBLE} ORDER BY d.ts DESC LIMIT ${RANGE_ROWS}`,
        )
        .all(p) as Row[]
    ).reverse();
  const imp = (r: Row) => effectiveImportance({ kind: r.kind, importance: r.importance, pinned: r.pinned === 1, at: r.at }, now);
  const episodes = rows('episode').sort((a, b) => imp(b) - imp(a));
  const ordered = [...rows('summary'), ...episodes].slice(0, limit);
  return hits(
    db,
    ordered.map((r, i) => ({ r, score: 1 / (RRF_K + i + 1) })),
    p,
  );
}

/** Source episodes obey the same privacy filters as the hits: an id is a pointer into that episode. */
const LIVE_SOURCE = `x.forget_at IS NULL AND (:noLocal = 0 OR (x.local_only = 0 AND x.source NOT IN (SELECT value FROM json_each(:localSrc))))
  AND (:noTainted = 0 OR x.tainted = 0)`;

function hits(db: Db, scored: { r: Row; score: number }[], p: Params): MemoryHit[] {
  const sources: Partial<Record<MemoryItemKind, ReturnType<Db['raw']['prepare']>>> = {
    fact: db.raw.prepare(`SELECT s.episode_id AS id FROM fact_sources s JOIN episodes x ON x.id = s.episode_id
      WHERE s.fact_id = :id AND ${LIVE_SOURCE} ORDER BY x.ts DESC LIMIT ${EPISODE_IDS}`),
    entity: db.raw.prepare(`SELECT m.episode_id AS id FROM episode_entities m JOIN episodes x ON x.id = m.episode_id
      WHERE m.entity_id = :id AND ${LIVE_SOURCE} ORDER BY x.ts DESC LIMIT ${EPISODE_IDS}`),
    summary: db.raw.prepare(`SELECT m.episode_id AS id FROM summary_episodes m JOIN episodes x ON x.id = m.episode_id
      WHERE m.summary_id = :id AND ${LIVE_SOURCE} ORDER BY x.ts LIMIT ${EPISODE_IDS}`),
  };
  const flags = { noLocal: p.noLocal, noTainted: p.noTainted, localSrc: p.localSrc };
  return scored.map(({ r, score }) => {
    const stmt = sources[r.kind];
    const episodeIds =
      r.kind === 'episode' ? [r.refId] : stmt ? (stmt.all({ ...flags, id: r.refId }) as { id: string }[]).map((x) => x.id) : [];
    return {
      kind: r.kind,
      id: r.refId,
      text: r.text,
      ts: r.ts,
      validFrom: r.validFrom,
      validTo: r.validTo,
      confidence: r.kind === 'fact' ? r.confidence : null,
      score,
      localOnly: r.localOnly === 1,
      tainted: r.tainted === 1,
      episodeIds,
    };
  });
}

/** Never throws on a time phrase: an unreadable one means no range. */
function safely<T>(f: () => T, fallback: T): T {
  try {
    return f();
  } catch (e) {
    log.warn('memory.recall.when_failed', { error: e instanceof Error ? e.name : 'unknown' });
    return fallback;
  }
}

/**
 * Hybrid recall (Agumaga): exact words (FTS5) and meaning (vectors) fused by reciprocal rank, the facts of
 * the best entities added, weighted by decayed importance and fact confidence, within a time range if any.
 * A range read from the query's own words that finds nothing is dropped and the whole query searched; an explicit
 * range (`from`/`to` or `when`) is never widened.
 */
export async function recall(q: RecallQuery, deps: RecallDeps): Promise<RecallResult> {
  const limit = Math.min(50, Math.max(1, Math.floor(q.limit ?? 10) || 10));
  let range: WhenRange | null = null;
  let text = q.query;
  let inferred = false;
  if (q.from !== undefined || q.to !== undefined) {
    range = { from: q.from ?? 0, to: q.to ?? Number.MAX_SAFE_INTEGER };
  } else if (q.when) {
    const r = safely(() => resolveWhen(q.when!, deps.now, deps.timeZone), null);
    range = r && { from: r.from, to: r.to };
  } else {
    const s = safely(() => splitWhen(q.query, deps.now, deps.timeZone), { rest: q.query, range: null });
    ({ range } = s);
    text = s.rest;
    inferred = true;
  }

  let result = await search(text, q, range, deps, limit);
  if (result.hits.length === 0 && range && inferred) {
    range = null;
    result = await search(q.query, q, null, deps, limit);
  }
  if (q.touch && result.hits.length > 0) {
    new MemoryStore(deps.db, () => deps.now.getTime()).touch(result.hits, deps.now.getTime());
  }
  const activity = q.includeActivity && range && !q.excludeLocalOnly ? screenTime(deps.db, range) : null;
  return { range, hits: result.hits, activity, mode: result.hybrid ? 'hybrid' : 'fts_only' };
}
