import {
  ErrorCode,
  type EntityRecord,
  type EpisodeRecord,
  type FactRecord,
  type MemoryItemKind,
  type MemoryListParams,
  type MemoryRecord,
  type MemoryUpdateParams,
  type SummaryRecord,
} from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { RpcError } from '../rpc/server.js';
import { effectiveImportance } from './decay.js';
import { cleanText, normName } from './normalize.js';
import { MemoryStore } from './store.js';

/** One reply stays under the 1 MB frame: lists stop here and hand a cursor back. */
export const PAGE_BYTES = 900_000;
const RELATED = 50;
const DEFAULT_LIMIT = 50;

const invalid = (message: string) => new RpcError(ErrorCode.InvalidParams, message);
const bytes = (v: unknown) => Buffer.byteLength(JSON.stringify(v));

// Columns of each kind, named as the records want them.
const EPISODE_COLS = `id, ts, ended_at AS endedAt, source, title, content, importance, pinned, local_only AS localOnly, tainted,
  extraction, conversation_id AS conversationId, compacted_at AS compactedAt, max(ts, coalesce(last_access_at, 0)) AS at`;
const FACT_COLS = `f.id, f.subject_id AS subjectId, sn.name AS subjectName, f.predicate, f.object_entity_id AS objectId,
  o.name AS objectName, f.object_value AS value, f.statement, f.level, f.exclusive, f.valid_from AS validFrom,
  f.valid_to AS validTo, f.recorded_at AS recordedAt, f.status, f.confidence, f.importance, f.pinned,
  f.user_edited AS userEdited, f.local_only AS localOnly, f.tainted, max(f.recorded_at, coalesce(f.last_access_at, 0)) AS at`;
const FACT_FROM = 'facts f JOIN entities sn ON sn.id = f.subject_id LEFT JOIN entities o ON o.id = f.object_entity_id';
const ENTITY_COLS = `id, kind AS entityKind, name, first_seen_at AS firstSeenAt, last_seen_at AS lastSeenAt,
  mention_count AS mentionCount, importance, pinned, local_only AS localOnly, max(last_seen_at, coalesce(last_access_at, 0)) AS at`;
const SUMMARY_COLS = `id, period, period_start AS periodStart, period_end AS periodEnd, content, stats_json AS statsJson,
  local_only AS localOnly, model, created_at AS createdAt`;

type Row = Record<string, any>;

/** Last day of a summary period (civil date arithmetic, no time zone needed). */
function lastDay(period: 'day' | 'week', start: string): string {
  if (period === 'day') return start;
  const [y, m, d] = start.split('-').map(Number) as [number, number, number];
  return new Date(Date.UTC(y, m - 1, d + 6)).toISOString().slice(0, 10);
}

/** A database row as its protocol record (`row` from the columns above; facts carry their source episodes). */
export function toRecord(kind: MemoryItemKind, row: Row, now: number): MemoryRecord {
  const eff = (k: MemoryItemKind) => effectiveImportance({ kind: k, importance: row.importance, pinned: row.pinned === 1, at: row.at }, now);
  switch (kind) {
    case 'episode':
      return {
        kind,
        id: row.id,
        ts: row.ts,
        endedAt: row.endedAt,
        source: row.source,
        title: row.title,
        content: row.content,
        importance: row.importance,
        effectiveImportance: eff(kind),
        pinned: row.pinned === 1,
        localOnly: row.localOnly === 1,
        tainted: row.tainted === 1,
        extraction: row.extraction,
        conversationId: row.conversationId,
        compacted: row.compactedAt !== null,
      } satisfies EpisodeRecord;
    case 'fact':
      return {
        kind,
        id: row.id,
        subjectId: row.subjectId,
        subjectName: row.subjectName,
        predicate: row.predicate,
        objectId: row.objectId,
        objectName: row.objectName,
        value: row.value,
        statement: row.statement,
        level: row.level,
        exclusive: row.exclusive === 1,
        validFrom: row.validFrom,
        validTo: row.validTo,
        recordedAt: row.recordedAt,
        status: row.status,
        confidence: row.confidence,
        importance: row.importance,
        effectiveImportance: eff(kind),
        pinned: row.pinned === 1,
        userEdited: row.userEdited === 1,
        localOnly: row.localOnly === 1,
        tainted: row.tainted === 1,
        sourceEpisodeIds: row.sourceEpisodeIds ?? [],
      } satisfies FactRecord;
    case 'entity':
      return {
        kind,
        id: row.id,
        entityKind: row.entityKind,
        name: row.name,
        aliases: row.aliases ?? [],
        firstSeenAt: row.firstSeenAt,
        lastSeenAt: row.lastSeenAt,
        mentionCount: row.mentionCount,
        importance: row.importance,
        effectiveImportance: eff(kind),
        pinned: row.pinned === 1,
        localOnly: row.localOnly === 1,
      } satisfies EntityRecord;
    case 'summary': {
      let stats: SummaryRecord['stats'] = { conversations: 0, newFacts: 0, activity: [] };
      try {
        stats = { ...stats, ...(JSON.parse(row.statsJson) as Partial<SummaryRecord['stats']>) };
      } catch {
        // A malformed stats row shows as empty.
      }
      return {
        kind,
        id: row.id,
        period: row.period,
        periodStart: row.periodStart,
        periodEnd: lastDay(row.period, row.periodStart),
        content: row.content,
        stats,
        localOnly: row.localOnly === 1,
        model: row.model,
        createdAt: row.createdAt,
      } satisfies SummaryRecord;
    }
  }
}

/** Source episodes (live) of facts, aliases of entities: added to the rows. */
function complete(db: Db, kind: MemoryItemKind, rows: Row[]): Row[] {
  if (kind === 'fact') {
    const src = db.raw.prepare(
      'SELECT s.episode_id AS id FROM fact_sources s JOIN episodes e ON e.id = s.episode_id WHERE s.fact_id = ? AND e.forget_at IS NULL ORDER BY e.ts',
    );
    for (const r of rows) r.sourceEpisodeIds = (src.all(r.id) as { id: string }[]).map((x) => x.id);
  }
  if (kind === 'entity') {
    const al = db.raw.prepare('SELECT alias FROM entity_aliases WHERE entity_id = ? ORDER BY alias');
    for (const r of rows) r.aliases = (al.all(r.id) as { alias: string }[]).map((x) => x.alias);
  }
  return rows;
}

/**
 * A summary the owner can see: not suppressed, not emptied, and with its search document (forget drops it while a
 * covered item waits for its purge). For an unaliased `summaries`.
 */
export const LIVE_SUMMARY = "suppressed = 0 AND content != '' AND EXISTS (SELECT 1 FROM memory_docs WHERE kind = 'summary' AND ref_id = summaries.id)";

/** Sort key of each kind (newest first), and the live-rows condition. */
const LIST: Record<MemoryItemKind, { from: string; cols: string; key: string; id: string; live: string }> = {
  episode: { from: 'episodes', cols: EPISODE_COLS, key: 'ts', id: 'id', live: 'forget_at IS NULL' },
  fact: { from: FACT_FROM, cols: FACT_COLS, key: 'f.recorded_at', id: 'f.id', live: 'f.forget_at IS NULL' },
  entity: { from: 'entities', cols: ENTITY_COLS, key: 'last_seen_at', id: 'id', live: 'forget_at IS NULL' },
  summary: { from: 'summaries', cols: SUMMARY_COLS, key: 'period_end', id: 'id', live: LIVE_SUMMARY },
};

function decodeCursor(cursor: string): { k: number; id: string } {
  try {
    const c = JSON.parse(Buffer.from(cursor, 'base64url').toString('utf8')) as { k?: unknown; id?: unknown };
    if (typeof c.k === 'number' && Number.isFinite(c.k) && typeof c.id === 'string') return { k: c.k, id: c.id };
  } catch {
    // Falls through to the error.
  }
  throw invalid('invalid cursor');
}
const encodeCursor = (k: number, id: string) => Buffer.from(JSON.stringify({ k, id })).toString('base64url');

/**
 * One page of records, newest first (keyset on the kind's time and id, so pages neither repeat nor skip as rows
 * arrive); forgotten and pending-forget rows never. Stops at `limit` or at the frame budget.
 */
export function listRecords(db: Db, q: MemoryListParams, now: number): { items: MemoryRecord[]; next: string | null } {
  const l = LIST[q.kind];
  const where = [l.live];
  const args: unknown[] = [];
  if (q.from !== undefined) where.push(`${l.key} >= ?`), args.push(q.from);
  if (q.to !== undefined) where.push(`${l.key} < ?`), args.push(q.to);
  if (q.kind === 'fact' && !q.includeSuperseded) where.push("f.status = 'active'");
  if (q.entityId !== undefined) {
    if (q.kind === 'fact') where.push('(f.subject_id = ? OR f.object_entity_id = ?)'), args.push(q.entityId, q.entityId);
    if (q.kind === 'episode') where.push('id IN (SELECT episode_id FROM episode_entities WHERE entity_id = ?)'), args.push(q.entityId);
  }
  if (q.cursor) {
    const c = decodeCursor(q.cursor);
    where.push(`(${l.key}, ${l.id}) < (?, ?)`);
    args.push(c.k, c.id);
  }
  const limit = q.limit ?? DEFAULT_LIMIT;
  const rows = db.raw
    .prepare(`SELECT ${l.cols}, ${l.key} AS sortKey FROM ${l.from} WHERE ${where.join(' AND ')} ORDER BY ${l.key} DESC, ${l.id} DESC LIMIT ?`)
    .all(...args, limit + 1) as Row[];
  const items: MemoryRecord[] = [];
  let size = 0;
  let last: Row | null = null;
  for (const row of complete(db, q.kind, rows.slice(0, limit))) {
    const record = toRecord(q.kind, row, now);
    size += bytes(record);
    if (size > PAGE_BYTES && items.length > 0) break;
    items.push(record);
    last = row;
  }
  const more = items.length < rows.length;
  return { items, next: more && last ? encodeCursor(last.sortKey, last.id) : null };
}

/** One live record, without its links; `null` if gone. */
export function readRecord(db: Db, kind: MemoryItemKind, id: string, now: number): MemoryRecord | null {
  const row = one(db, kind, id);
  return row ? toRecord(kind, row, now) : null;
}

function one(db: Db, kind: MemoryItemKind, id: string): Row | null {
  const l = LIST[kind];
  const row = db.raw.prepare(`SELECT ${l.cols} FROM ${l.from} WHERE ${l.id} = ? AND ${l.live}`).get(id) as Row | undefined;
  return row ? complete(db, kind, [row])[0]! : null;
}

/** Records of `rows` while they fit in `budget` bytes. */
function fit<T extends MemoryRecord>(kind: MemoryItemKind, rows: Row[], db: Db, now: number, budget: { left: number }): T[] {
  const out: T[] = [];
  for (const row of complete(db, kind, rows)) {
    const r = toRecord(kind, row, now) as T;
    const n = bytes(r);
    if (n > budget.left) break;
    budget.left -= n;
    out.push(r);
  }
  return out;
}

/** A record and what it is linked to (at most 50 of each, within the frame budget); `null` if gone. */
export function getRecord(
  db: Db,
  kind: MemoryItemKind,
  id: string,
  now: number,
): { record: MemoryRecord; facts: FactRecord[]; episodes: EpisodeRecord[]; entities: EntityRecord[] } | null {
  const row = one(db, kind, id);
  if (!row) return null;
  const record = toRecord(kind, row, now);
  const budget = { left: PAGE_BYTES - bytes(record) };
  const rows = (sql: string, id: string) => db.raw.prepare(sql).all({ id }) as Row[];
  const factWhere: Record<MemoryItemKind, string> = {
    fact: 'f.id = @id AND 0',
    entity: 'f.subject_id = @id OR f.object_entity_id = @id',
    episode: 'f.id IN (SELECT fact_id FROM fact_sources WHERE episode_id = @id)',
    summary: 'f.id IN (SELECT s.fact_id FROM fact_sources s JOIN summary_episodes m ON m.episode_id = s.episode_id WHERE m.summary_id = @id)',
  };
  const episodeWhere: Record<MemoryItemKind, string> = {
    fact: 'id IN (SELECT episode_id FROM fact_sources WHERE fact_id = @id)',
    entity: 'id IN (SELECT episode_id FROM episode_entities WHERE entity_id = @id)',
    episode: 'id = @id AND 0',
    summary: 'id IN (SELECT episode_id FROM summary_episodes WHERE summary_id = @id)',
  };
  const entityWhere: Record<MemoryItemKind, string> = {
    fact: 'id IN (SELECT subject_id FROM facts WHERE id = @id UNION SELECT object_entity_id FROM facts WHERE id = @id)',
    entity: `id IN (SELECT b_id FROM edges WHERE a_id = @id UNION SELECT a_id FROM edges WHERE b_id = @id)`,
    episode: 'id IN (SELECT entity_id FROM episode_entities WHERE episode_id = @id)',
    summary: 'id IN (SELECT m.entity_id FROM episode_entities m JOIN summary_episodes s ON s.episode_id = m.episode_id WHERE s.summary_id = @id)',
  };
  // Small records first, so the long episode texts do not crowd the others out.
  const entities = fit<EntityRecord>(
    'entity',
    rows(`SELECT ${ENTITY_COLS} FROM entities WHERE (${entityWhere[kind]}) AND forget_at IS NULL ORDER BY last_seen_at DESC LIMIT ${RELATED}`, id),
    db,
    now,
    budget,
  );
  const facts = fit<FactRecord>(
    'fact',
    rows(`SELECT ${FACT_COLS} FROM ${FACT_FROM} WHERE (${factWhere[kind]}) AND f.forget_at IS NULL ORDER BY f.recorded_at DESC LIMIT ${RELATED}`, id),
    db,
    now,
    budget,
  );
  const episodes = fit<EpisodeRecord>(
    'episode',
    rows(`SELECT ${EPISODE_COLS} FROM episodes WHERE (${episodeWhere[kind]}) AND forget_at IS NULL ORDER BY ts DESC LIMIT ${RELATED}`, id),
    db,
    now,
    budget,
  );
  return { record, facts, episodes, entities };
}

const audit = (db: Db, kind: MemoryItemKind, id: string, fields: string[]) =>
  appendAudit(db, { actor: 'user', action: 'memory.edit', payload: { kind, id, fields } });

/**
 * The owner's edit. A fact becomes user-edited with full confidence, its document re-indexed (embedded again
 * by the worker) and the summaries quoting its old statement written again; a renamed entity keeps its old
 * name as an alias; an edited episode is locked against extraction. Audited with field names only.
 */
export function updateRecord(db: Db, p: MemoryUpdateParams, now: number): { kind: MemoryItemKind; id: string } {
  const store = new MemoryStore(db, () => now);
  const fields = Object.keys(p.patch);
  if (fields.length === 0) throw invalid('empty patch');
  db.raw.transaction(() => {
    if (p.kind === 'fact') {
      const f = store.getFact(p.id);
      if (!f || f.forgetAt !== null) throw invalid('unknown memory item');
      const statement = p.patch.statement !== undefined ? cleanText(p.patch.statement, 300) : f.statement;
      if (!statement) throw invalid('empty statement');
      const validFrom = p.patch.validFrom !== undefined ? p.patch.validFrom : f.validFrom;
      const validTo = p.patch.validTo !== undefined ? p.patch.validTo : f.validTo;
      if (validFrom !== null && validTo !== null && validTo < validFrom) throw invalid('validTo before validFrom');
      db.raw
        .prepare('UPDATE facts SET statement = ?, valid_from = ?, valid_to = ?, user_edited = 1, confidence = 1 WHERE id = ?')
        .run(statement, validFrom, validTo, p.id);
      if (statement !== f.statement && f.statement !== '') {
        db.raw.prepare('UPDATE summaries SET stale = 1 WHERE suppressed = 0 AND instr(content, ?) > 0').run(f.statement);
      }
      store.reindex('fact', p.id);
    } else if (p.kind === 'entity') {
      const e = store.getEntity(p.id);
      if (!e || e.forgetAt !== null) throw invalid('unknown memory item');
      const name = p.patch.name !== undefined ? cleanText(p.patch.name, 120) : e.name;
      if (!name) throw invalid('empty name');
      const addAlias = db.raw.prepare('INSERT OR IGNORE INTO entity_aliases (entity_id, alias, alias_norm) VALUES (?, ?, ?)');
      if (p.patch.aliases !== undefined) {
        db.raw.prepare('DELETE FROM entity_aliases WHERE entity_id = ?').run(p.id);
        for (const a of p.patch.aliases) {
          const alias = cleanText(a, 120);
          if (normName(alias)) addAlias.run(p.id, alias, normName(alias));
        }
      }
      if (name !== e.name && normName(e.name)) addAlias.run(p.id, e.name, normName(e.name));
      db.raw
        .prepare('UPDATE entities SET name = ?, name_norm = ?, kind = ?, user_edited = 1, updated_at = ? WHERE id = ?')
        .run(name, normName(name), p.patch.entityKind ?? e.kind, now, p.id);
      // The name itself is not an alias.
      db.raw.prepare('DELETE FROM entity_aliases WHERE entity_id = ? AND alias_norm = ?').run(p.id, normName(name));
      store.reindex('entity', p.id);
    } else {
      const ep = store.getEpisode(p.id);
      if (!ep || ep.forgetAt !== null) throw invalid('unknown memory item');
      db.raw
        .prepare('UPDATE episodes SET title = ?, importance = ?, user_edited = 1 WHERE id = ?')
        .run(p.patch.title !== undefined ? cleanText(p.patch.title, 120) || ep.title : ep.title, p.patch.importance ?? ep.importance, p.id);
      store.reindex('episode', p.id);
    }
    audit(db, p.kind, p.id, fields);
  })();
  return { kind: p.kind, id: p.id };
}

const PINNABLE: Partial<Record<MemoryItemKind, string>> = { episode: 'episodes', fact: 'facts', entity: 'entities' };

/** Pins or unpins an episode, fact or entity (pinned: never decays, never condensed); summaries cannot be pinned. */
export function pinRecord(db: Db, p: { kind: MemoryItemKind; id: string; pinned: boolean }): boolean {
  const table = PINNABLE[p.kind];
  if (!table) return false;
  return db.raw.prepare(`UPDATE ${table} SET pinned = ? WHERE id = ? AND forget_at IS NULL`).run(+p.pinned, p.id).changes > 0;
}
