import { randomBytes } from 'node:crypto';
import type { ForgetReport, ForgetTarget, MemoryItemKind } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { pruneActivity } from './activity.js';
import { effectiveImportance } from './decay.js';
import type { MemorySettings } from './settings.js';
import { MemoryStore, SELF_ENTITY_ID } from './store.js';
import type { VectorIndex } from './vectors.js';

/** A memory the agent forgets stays restorable this long, hidden everywhere, then is purged. */
export const GRACE_MS = 10 * 60_000;

export interface ForgetCtx {
  db: Db;
  index: VectorIndex | null;
  now: () => number;
}

type By = 'user' | 'agent' | 'decay';
type GraceKind = 'episode' | 'fact' | 'entity';
type Ref = { kind: GraceKind; id: string };

const DAY_MS = 86_400_000;
const HOUR_MS = 3_600_000;
const AUDIT_TARGETS = 50;
const TABLE: Record<GraceKind, string> = { episode: 'episodes', fact: 'facts', entity: 'entities' };

/** Grace batches (`token → refs`), in memory only: after a restart the purge simply happens. */
const pending = new Map<string, Ref[]>();

const emptyReport = (): ForgetReport => ({
  episodes: 0,
  facts: 0,
  entities: 0,
  summaries: 0,
  messages: 0,
  documents: 0,
  vectors: 0,
  activity: 0,
});

const ids = (rows: unknown[]) => (rows as { id: string }[]).map((r) => r.id);

/** Audit payload: ids and counts only, never content. */
function auditForget(db: Db, by: By, targets: ForgetTarget[], report: ForgetReport, mode?: 'grace'): void {
  appendAudit(db, {
    actor: by === 'decay' ? 'system' : by,
    action: 'memory.forget',
    payload: {
      by,
      ...(mode ? { mode } : {}),
      targets: targets
        .slice(0, AUDIT_TARGETS)
        .map((t) => (t.kind === 'activity' ? { kind: t.kind, from: t.from, to: t.to } : { kind: t.kind, id: t.id })),
      more: Math.max(0, targets.length - AUDIT_TARGETS),
      report,
    },
  });
}

/** Deleted documents and their vectors (the delete trigger would also drop them). */
function dropDocs(ctx: ForgetCtx, refs: { kind: MemoryItemKind; refId: string }[], report: ForgetReport): void {
  if (refs.length === 0) return;
  const find = ctx.db.raw.prepare('SELECT id FROM memory_docs WHERE kind = ? AND ref_id = ?');
  const docIds = refs.flatMap((r) => (find.all(r.kind, r.refId) as { id: number }[]).map((d) => d.id));
  report.vectors += ctx.index?.model() ? ctx.index.delete(docIds) : 0;
  report.documents += new MemoryStore(ctx.db, ctx.now).removeDocs(refs).length;
}

/** After a purge: deleted terms merged out of the FTS index, and no deleted page left in a WAL file. */
function settleFiles(db: Db): void {
  db.raw.exec("INSERT INTO memory_fts(memory_fts) VALUES ('optimize')");
  if (String(db.raw.pragma('journal_mode', { simple: true })).toLowerCase() === 'wal') {
    db.raw.pragma('wal_checkpoint(TRUNCATE)');
  }
}

/** Deletes the conversation messages of an episode, and the conversation once it is empty. */
function deleteMessages(db: Db, e: { conversationId: string | null; first: number | null; last: number | null }): number {
  if (e.conversationId === null || e.first === null || e.last === null) return 0;
  const n = db.raw
    .prepare('DELETE FROM messages WHERE conversation_id = ? AND id BETWEEN ? AND ?')
    .run(e.conversationId, e.first, e.last).changes;
  if (!db.raw.prepare('SELECT 1 FROM messages WHERE conversation_id = ? LIMIT 1').get(e.conversationId)) {
    db.raw.prepare('DELETE FROM conversations WHERE id = ?').run(e.conversationId);
  }
  return n;
}

/**
 * Forgets for good, in one transaction: rows deleted (secure_delete zeroes their pages), documents and vectors
 * removed, summaries holding a forgotten episode emptied and marked stale. Audited with ids and counts only.
 */
export function forgetNow(ctx: ForgetCtx, targets: ForgetTarget[], by: By): ForgetReport {
  const { db } = ctx;
  const report = emptyReport();
  const store = new MemoryStore(db, ctx.now);
  const pick = (kind: string) => new Set(targets.flatMap((t) => (t.kind === kind && 'id' in t ? [t.id] : [])));

  db.raw.transaction(() => {
    const episodeIds = pick('episode');
    const factIds = pick('fact');
    const entityIds = pick('entity');
    entityIds.delete(SELF_ENTITY_ID);
    const suppressIds = pick('summary');
    const docs: { kind: MemoryItemKind; refId: string }[] = [];
    const touched = new Set<string>();

    // Before any episode goes: a fact whose every source is forgotten goes with them; the others lose a source.
    const sourcesOf = db.raw.prepare('SELECT episode_id AS id FROM fact_sources WHERE fact_id = ?');
    const losing = new Set<string>();
    for (const ep of episodeIds) {
      for (const f of ids(db.raw.prepare('SELECT fact_id AS id FROM fact_sources WHERE episode_id = ?').all(ep))) {
        if (ids(sourcesOf.all(f)).every((s) => episodeIds.has(s))) factIds.add(f);
        else losing.add(f);
      }
    }
    for (const ent of entityIds) {
      for (const f of ids(db.raw.prepare('SELECT id FROM facts WHERE subject_id = ? OR object_entity_id = ?').all(ent, ent))) factIds.add(f);
    }
    // An explicitly forgotten fact must not come back from its episode.
    for (const t of targets) {
      if (t.kind !== 'fact') continue;
      for (const ep of ids(sourcesOf.all(t.id))) {
        if (!episodeIds.has(ep)) db.raw.prepare("UPDATE episodes SET extraction = 'done' WHERE id = ?").run(ep);
      }
    }

    // Facts (before entities: their foreign keys do not cascade). A fact closed by a forgotten one is reopened.
    const relations = new Map<string, { subject: string; predicate: string }>();
    for (const f of factIds) {
      const row = db.raw
        .prepare(
          `SELECT subject_id AS subject, object_entity_id AS object, predicate,
             coalesce(valid_from, (SELECT min(e.ts) FROM fact_sources s JOIN episodes e ON e.id = s.episode_id WHERE s.fact_id = facts.id),
               recorded_at) AS start
           FROM facts WHERE id = ?`,
        )
        .get(f) as { subject: string; object: string | null; predicate: string; start: number } | undefined;
      if (!row) continue;
      touched.add(row.subject);
      if (row.object) touched.add(row.object);
      for (const older of ids(
        db.raw
          .prepare('SELECT id FROM facts WHERE superseded_by = ? AND forget_at IS NULL AND valid_to >= ?')
          .all(f, row.start),
      )) {
        if (factIds.has(older)) continue;
        db.raw.prepare("UPDATE facts SET status = 'active', superseded_by = NULL, valid_to = NULL WHERE id = ?").run(older);
        relations.set(`${row.subject}\u0000${row.predicate}`, { subject: row.subject, predicate: row.predicate });
      }
      db.raw.prepare('UPDATE facts SET superseded_by = NULL WHERE superseded_by = ?').run(f);
      report.facts += db.raw.prepare('DELETE FROM facts WHERE id = ?').run(f).changes;
      docs.push({ kind: 'fact', refId: f });
    }
    for (const r of relations.values()) {
      if (!entityIds.has(r.subject)) store.resettle(r.subject, r.predicate);
    }

    // Episodes.
    const stale = new Set<string>();
    for (const ep of episodeIds) {
      const e = db.raw
        .prepare('SELECT ts, conversation_id AS conversationId, first_message_id AS first, last_message_id AS last FROM episodes WHERE id = ?')
        .get(ep) as { ts: number; conversationId: string | null; first: number | null; last: number | null } | undefined;
      if (!e) continue;
      db.raw.prepare('DELETE FROM fact_sources WHERE episode_id = ?').run(ep);
      const mentions = db.raw
        .prepare('SELECT entity_id AS id, count FROM episode_entities WHERE episode_id = ? ORDER BY entity_id')
        .all(ep) as { id: string; count: number }[];
      for (const m of mentions) {
        db.raw.prepare('UPDATE entities SET mention_count = max(0, mention_count - ?) WHERE id = ?').run(m.count, m.id);
        touched.add(m.id);
      }
      // The co-mentions this episode made (`mentions` is sorted, as edges require a < b).
      for (let i = 0; i < mentions.length; i++) {
        for (let j = i + 1; j < mentions.length; j++) {
          db.raw
            .prepare("UPDATE edges SET weight = weight - 1 WHERE a_id = ? AND b_id = ? AND kind = 'co_mention'")
            .run(mentions[i]!.id, mentions[j]!.id);
        }
      }
      db.raw.prepare('DELETE FROM edges WHERE weight <= 0').run();
      report.messages += deleteMessages(db, e);
      for (const s of ids(
        db.raw
          .prepare(
            `SELECT id FROM summaries WHERE suppressed = 0 AND (
               id IN (SELECT summary_id FROM summary_episodes WHERE episode_id = ?)
               OR (? < period_end AND ? >= period_end - CASE period WHEN 'week' THEN ? ELSE ? END))`,
          )
          .all(ep, e.ts, e.ts, 7 * DAY_MS + HOUR_MS, DAY_MS + HOUR_MS),
      )) {
        stale.add(s);
      }
      report.episodes += db.raw.prepare('DELETE FROM episodes WHERE id = ?').run(ep).changes;
      docs.push({ kind: 'episode', refId: ep });
    }
    // Facts that kept other sources: flags from those sources only.
    for (const f of losing) {
      if (factIds.has(f)) continue;
      db.raw
        .prepare(
          `UPDATE facts SET
             local_only = EXISTS (SELECT 1 FROM fact_sources s JOIN episodes e ON e.id = s.episode_id WHERE s.fact_id = facts.id AND e.local_only = 1),
             tainted = EXISTS (SELECT 1 FROM fact_sources s JOIN episodes e ON e.id = s.episode_id WHERE s.fact_id = facts.id AND e.tainted = 1)
           WHERE id = ?`,
        )
        .run(f);
      db.raw
        .prepare(`UPDATE memory_docs SET (local_only, tainted) = (SELECT local_only, tainted FROM facts WHERE id = ?) WHERE kind = 'fact' AND ref_id = ?`)
        .run(f, f);
    }

    // Summaries: emptied; stale ones are written again (Task 13), suppressed ones never.
    for (const s of suppressIds) {
      report.summaries += db.raw.prepare("UPDATE summaries SET content = '', stale = 0, suppressed = 1 WHERE id = ?").run(s).changes;
      docs.push({ kind: 'summary', refId: s });
    }
    for (const s of stale) {
      if (suppressIds.has(s)) continue;
      report.summaries += db.raw.prepare("UPDATE summaries SET content = '', stale = 1 WHERE id = ?").run(s).changes;
      docs.push({ kind: 'summary', refId: s });
    }

    // Entities: aliases, mentions, edges and merge candidates cascade.
    const orphan = db.raw.prepare(
      `SELECT 1 FROM entities n WHERE n.id = ? AND n.pinned = 0 AND n.user_edited = 0
         AND NOT EXISTS (SELECT 1 FROM episode_entities m WHERE m.entity_id = n.id)
         AND NOT EXISTS (SELECT 1 FROM facts f WHERE f.subject_id = n.id OR f.object_entity_id = n.id)`,
    );
    for (const n of touched) if (n !== SELF_ENTITY_ID && orphan.get(n)) entityIds.add(n);
    for (const n of entityIds) {
      report.entities += db.raw.prepare('DELETE FROM entities WHERE id = ?').run(n).changes;
      docs.push({ kind: 'entity', refId: n });
    }

    for (const t of targets) {
      if (t.kind !== 'activity') continue;
      report.activity += db.raw.prepare('DELETE FROM activity WHERE started_at < ? AND ended_at > ?').run(t.to, t.from).changes;
    }

    dropDocs(ctx, docs, report);
    auditForget(db, by, targets, report);
  })();
  settleFiles(db);
  return report;
}

/**
 * The agent's forget: targets and the facts that rest only on them are hidden at once (documents and vectors
 * removed) and purged after `GRACE_MS`, unless `restoreForgotten(token)` comes first. The rows stay in the
 * encrypted database meanwhile. Summaries and activity have no grace: they are forgotten at once.
 */
export function forgetLater(ctx: ForgetCtx, targets: ForgetTarget[], by: 'agent'): { report: ForgetReport; token: string } {
  const { db } = ctx;
  const deferred = targets.filter((t): t is Ref => t.kind === 'episode' || t.kind === 'fact' || t.kind === 'entity');
  const rest = targets.filter((t) => !deferred.includes(t as Ref));
  const report = rest.length > 0 ? forgetNow(ctx, rest, by) : emptyReport();
  const refs: Ref[] = [];
  const at = ctx.now() + GRACE_MS;

  db.raw.transaction(() => {
    const hide = (kind: GraceKind, id: string) => {
      if (kind === 'entity' && id === SELF_ENTITY_ID) return;
      if (db.raw.prepare(`UPDATE ${TABLE[kind]} SET forget_at = ? WHERE id = ? AND forget_at IS NULL`).run(at, id).changes === 0) return;
      refs.push({ kind, id });
      report[kind === 'episode' ? 'episodes' : kind === 'fact' ? 'facts' : 'entities']++;
    };
    for (const t of deferred) {
      hide(t.kind, t.id);
      if (t.kind === 'entity' && t.id !== SELF_ENTITY_ID) {
        for (const f of ids(db.raw.prepare('SELECT id FROM facts WHERE subject_id = ? OR object_entity_id = ?').all(t.id, t.id))) hide('fact', f);
      }
    }
    // Facts with no source left that is not being forgotten.
    for (const t of deferred) {
      if (t.kind !== 'episode') continue;
      const facts = ids(
        db.raw
          .prepare(
            `SELECT s.fact_id AS id FROM fact_sources s WHERE s.episode_id = ? AND NOT EXISTS (
               SELECT 1 FROM fact_sources o JOIN episodes e ON e.id = o.episode_id WHERE o.fact_id = s.fact_id AND e.forget_at IS NULL)`,
          )
          .all(t.id),
      );
      for (const f of facts) hide('fact', f);
    }
    dropDocs(ctx, refs.map((r) => ({ kind: r.kind, refId: r.id })), report);
    auditForget(db, by, targets, report, 'grace');
  })();
  const token = randomBytes(8).toString('hex');
  pending.set(token, refs);
  return { report, token };
}

/** Undoes a `forgetLater` batch within its grace period: rows shown again, documents re-indexed (embedded again). */
export function restoreForgotten(ctx: ForgetCtx, token: string): boolean {
  const refs = pending.get(token);
  if (!refs) return false;
  pending.delete(token);
  const store = new MemoryStore(ctx.db, ctx.now);
  const now = ctx.now();
  const restored = ctx.db.raw.transaction(() => {
    let n = 0;
    for (const r of refs) {
      if (ctx.db.raw.prepare(`UPDATE ${TABLE[r.kind]} SET forget_at = NULL WHERE id = ? AND forget_at > ?`).run(r.id, now).changes === 0) continue;
      store.reindex(r.kind, r.id);
      n++;
    }
    if (n > 0) appendAudit(ctx.db, { actor: 'user', action: 'memory.restore', payload: { restored: n } });
    return n;
  })();
  return restored > 0;
}

/** Purges every row whose grace period has ended. */
export function purgeDue(ctx: ForgetCtx): ForgetReport {
  const now = ctx.now();
  const targets: ForgetTarget[] = (['episode', 'fact', 'entity'] as const).flatMap((kind) =>
    ids(ctx.db.raw.prepare(`SELECT id FROM ${TABLE[kind]} WHERE forget_at <= ?`).all(now)).map((id) => ({ kind, id })),
  );
  return targets.length > 0 ? forgetNow(ctx, targets, 'agent') : emptyReport();
}

export function nextPurgeAt(db: Db): number | null {
  const row = db.raw
    .prepare(
      `SELECT min(t) AS t FROM (SELECT min(forget_at) AS t FROM episodes UNION ALL SELECT min(forget_at) FROM facts
         UNION ALL SELECT min(forget_at) FROM entities)`,
    )
    .get() as { t: number | null };
  return row.t;
}

/**
 * Decay compaction, off unless `compactAfterDays` is set (owner decision): old, unpinned, faded episodes already
 * covered by a daily summary keep only their title; their messages are deleted. Also prunes old activity.
 */
export function compactDecayed(ctx: ForgetCtx, settings: MemorySettings): number {
  if (settings.compactAfterDays === null) return 0;
  const { db } = ctx;
  const now = ctx.now();
  const store = new MemoryStore(db, ctx.now);
  const rows = db.raw
    .prepare(
      `SELECT id, ts, importance, last_access_at AS lastAccessAt, conversation_id AS conversationId,
         first_message_id AS first, last_message_id AS last
       FROM episodes e WHERE pinned = 0 AND compacted_at IS NULL AND forget_at IS NULL AND ts < ?
         AND extraction IN ('done', 'skipped')
         AND EXISTS (SELECT 1 FROM summary_episodes m JOIN summaries s ON s.id = m.summary_id
           WHERE m.episode_id = e.id AND s.period = 'day' AND s.stale = 0 AND s.suppressed = 0 AND s.content != '')`,
    )
    .all(now - settings.compactAfterDays * DAY_MS) as {
    id: string;
    ts: number;
    importance: number;
    lastAccessAt: number | null;
    conversationId: string | null;
    first: number | null;
    last: number | null;
  }[];
  const faded = rows.filter(
    (r) => effectiveImportance({ kind: 'episode', importance: r.importance, pinned: false, at: Math.max(r.ts, r.lastAccessAt ?? 0) }, now) < 0.1,
  );
  db.raw.transaction(() => {
    for (const r of faded) {
      deleteMessages(db, r);
      db.raw.prepare("UPDATE episodes SET content = '', compacted_at = ? WHERE id = ?").run(now, r.id);
      store.reindex('episode', r.id);
    }
    if (faded.length > 0) appendAudit(db, { actor: 'system', action: 'memory.compact', payload: { episodes: faded.length } });
    pruneActivity(db, now, settings.activityRetentionDays);
  })();
  if (faded.length > 0) settleFiles(db);
  return faded.length;
}
