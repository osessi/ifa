import { randomBytes } from 'node:crypto';
import type { ForgetReport, ForgetTarget, MemoryItemKind } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { log } from '../log.js';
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

/** `purge`: the end of a grace period, done by the system. */
type By = 'user' | 'agent' | 'decay' | 'purge';
type GraceKind = 'episode' | 'fact' | 'entity';
type Ref = { kind: GraceKind; id: string };
type SummaryDoc = { refId: string; text: string; ts: number; localOnly: number; tainted: number; createdAt: number };

const DAY_MS = 86_400_000;
const HOUR_MS = 3_600_000;
const AUDIT_TARGETS = 50;
const TABLE: Record<GraceKind, string> = { episode: 'episodes', fact: 'facts', entity: 'entities' };

/**
 * Summaries `s` holding episode `e`: linked to it, or whose period contains its time (an hour of slack for DST;
 * a neighbouring summary may be caught too, which only means it is written again).
 */
const COVERS = `(s.id IN (SELECT summary_id FROM summary_episodes WHERE episode_id = e.id)
  OR (e.ts < s.period_end AND e.ts >= s.period_end - CASE s.period WHEN 'week' THEN ${7 * DAY_MS + HOUR_MS} ELSE ${DAY_MS + HOUR_MS} END))`;

/** Summaries `s` that may hold fact `f`: their period took it as input, or their text quotes its statement. */
export const FACT_COVERS = `((f.recorded_at < s.period_end AND f.recorded_at >= s.period_end - CASE s.period WHEN 'week' THEN ${7 * DAY_MS + HOUR_MS} ELSE ${DAY_MS + HOUR_MS} END)
  OR (f.statement != '' AND instr(s.content, f.statement) > 0))`;

/**
 * Grace batches, in memory only: after a restart the purge simply happens. Hidden summary documents are kept
 * here to be put back as they were.
 */
const pending = new Map<string, { refs: Ref[]; summaries: SummaryDoc[]; expiresAt: number }>();
/** A WAL checkpoint was busy: tried again after the next purge. */
let walRetry = false;

function prunePending(now: number): void {
  for (const [token, batch] of pending) if (batch.expiresAt <= now) pending.delete(token);
}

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
    actor: by === 'user' || by === 'agent' ? by : 'system',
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

/**
 * Deletes the activity sessions matching `where`, and their numbers from the day summaries over them (an hour of
 * slack for DST, as in `COVERS`): per-app stats removed, screen-time-only summaries deleted with their documents.
 */
function deleteActivity(db: Db, where: string, params: number[], docs: { kind: MemoryItemKind; refId: string }[], report: ForgetReport): number {
  const span = db.raw.prepare(`SELECT min(started_at) AS lo, max(ended_at) AS hi FROM activity WHERE ${where}`).get(...params) as {
    lo: number | null;
    hi: number | null;
  };
  if (span.lo === null || span.hi === null) return 0;
  const over = `period = 'day' AND period_end > ? AND period_end - ${DAY_MS + HOUR_MS} < ?`;
  const gone = db.raw.prepare(`DELETE FROM summaries WHERE ${over} AND model IS NULL RETURNING id`).all(span.lo, span.hi) as { id: string }[];
  for (const g of gone) docs.push({ kind: 'summary', refId: g.id });
  report.summaries += gone.length;
  db.raw
    .prepare(`UPDATE summaries SET stats_json = json_remove(stats_json, '$.activity') WHERE ${over} AND json_type(stats_json, '$.activity') IS NOT NULL`)
    .run(span.lo, span.hi);
  return db.raw.prepare(`DELETE FROM activity WHERE ${where}`).run(...params).changes;
}

/** Activity past retention, and its numbers in summaries (see `deleteActivity`). Returns sessions removed. */
export function expireActivity(ctx: ForgetCtx, now: number, retentionDays: number): number {
  const docs: { kind: MemoryItemKind; refId: string }[] = [];
  const report = emptyReport();
  return ctx.db.raw.transaction(() => {
    const removed = deleteActivity(ctx.db, 'ended_at < ?', [now - retentionDays * DAY_MS], docs, report);
    dropDocs(ctx, docs, report);
    return removed;
  })();
}

/** After a purge: deleted terms merged out of the FTS index, and no deleted page left in a WAL file. */
function settleFiles(db: Db): void {
  db.raw.exec("INSERT INTO memory_fts(memory_fts) VALUES ('optimize')");
  if (String(db.raw.pragma('journal_mode', { simple: true })).toLowerCase() === 'wal') {
    const [r] = db.raw.pragma('wal_checkpoint(TRUNCATE)') as { busy: number }[];
    walRetry = r?.busy !== 0;
  } else {
    walRetry = false;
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
 * Lines auto recall wrote into stored user messages for memories that are gone (their document removed: forgotten,
 * pending forget, emptied summary) are cut out of those messages, so the history never replays them. Undo puts
 * nothing back: the next turn recalls the memory again. The prompt-cache prefix changes only here.
 */
function stripForgottenRecalls(db: Db): void {
  const gone = db.raw
    .prepare(
      `SELECT r.message_id AS messageId, r.kind, r.ref_id AS refId, r.line, m.content_json AS json FROM message_recalls r
       JOIN messages m ON m.id = r.message_id
       WHERE NOT EXISTS (SELECT 1 FROM memory_docs d WHERE d.kind = r.kind AND d.ref_id = r.ref_id)`,
    )
    .all() as { messageId: number; kind: string; refId: string; line: string; json: string }[];
  const write = db.raw.prepare('UPDATE messages SET content_json = ? WHERE id = ?');
  const drop = db.raw.prepare('DELETE FROM message_recalls WHERE message_id = ? AND kind = ? AND ref_id = ?');
  const contents = new Map<number, string>();
  for (const g of gone) {
    const json = contents.get(g.messageId) ?? g.json;
    const message = JSON.parse(json) as { content?: unknown };
    // Each memory is a whole line between the block's tags.
    if (typeof message.content === 'string') message.content = message.content.replace(`\n${g.line}\n`, '\n');
    contents.set(g.messageId, JSON.stringify(message));
    drop.run(g.messageId, g.kind, g.refId);
  }
  for (const [id, json] of contents) write.run(json, id);
}

/**
 * Forgets for good, in one transaction: rows deleted (secure_delete zeroes their pages), documents and vectors
 * removed, summaries holding a forgotten episode or fact emptied and marked stale. Audited with ids and counts only.
 */
export function forgetNow(ctx: ForgetCtx, targets: ForgetTarget[], by: Exclude<By, 'purge'>): ForgetReport {
  const report = forgetBatch(ctx, targets, by);
  settleFiles(ctx.db);
  return report;
}

function forgetBatch(ctx: ForgetCtx, targets: ForgetTarget[], by: By): ForgetReport {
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
    // Facts that go with a forgotten entity reopen nothing: « lives with Kossi » gone does not bring back « lives with Awa ».
    const viaEntity = new Set<string>();
    for (const ent of entityIds) {
      for (const f of ids(db.raw.prepare('SELECT id FROM facts WHERE subject_id = ? OR object_entity_id = ?').all(ent, ent))) {
        factIds.add(f);
        viaEntity.add(f);
      }
    }
    // An explicitly forgotten fact must not come back from its episode.
    for (const t of targets) {
      if (t.kind !== 'fact') continue;
      for (const ep of ids(sourcesOf.all(t.id))) {
        if (!episodeIds.has(ep)) db.raw.prepare("UPDATE episodes SET extraction = 'done' WHERE id = ?").run(ep);
      }
    }

    // Facts (before entities: their foreign keys do not cascade). What a forgotten or no longer trusted fact
    // closed is reopened, then its relation settled again.
    const relations = new Map<string, { subject: string; predicate: string }>();
    const factRow = db.raw.prepare('SELECT subject_id AS subject, object_entity_id AS object, predicate FROM facts WHERE id = ?');
    const factSummaries = db.raw.prepare(`SELECT s.id FROM summaries s, facts f WHERE f.id = ? AND s.suppressed = 0 AND ${FACT_COVERS}`);
    const stale = new Set<string>();
    // Provenance trust (sources being forgotten included, as they still exist here); the taint bit is sticky.
    const trusted = db.raw.prepare(
      `SELECT (user_edited OR EXISTS (SELECT 1 FROM fact_sources s JOIN episodes e ON e.id = s.episode_id
         WHERE s.fact_id = facts.id AND e.tainted = 0)) AS t FROM facts WHERE id = ?`,
    );
    const isTrusted = (f: string) => (trusted.get(f) as { t: number } | undefined)?.t === 1;
    const wasTrusted = new Set([...losing].filter(isTrusted));
    const reopen = (f: string, row: { subject: string; predicate: string }) => {
      // shortcut: an end date the closed fact had before it was closed is lost; it comes back open-ended.
      const n = db.raw
        .prepare("UPDATE facts SET status = 'active', superseded_by = NULL, valid_to = NULL WHERE superseded_by = ? AND forget_at IS NULL")
        .run(f).changes;
      if (n > 0) relations.set(`${row.subject}\u0000${row.predicate}`, row);
    };
    // An entity being forgotten later (purged target by target) counts as forgotten here too.
    const pendingEntity = db.raw.prepare('SELECT 1 FROM entities WHERE id = ? AND forget_at IS NOT NULL');
    const goingEntity = (id: string) => entityIds.has(id) || pendingEntity.get(id) !== undefined;
    for (const f of factIds) {
      const row = factRow.get(f) as { subject: string; object: string | null; predicate: string } | undefined;
      if (!row) continue;
      for (const s of ids(factSummaries.all(f))) stale.add(s);
      touched.add(row.subject);
      if (row.object) touched.add(row.object);
      if (!viaEntity.has(f) && !goingEntity(row.subject) && !(row.object && goingEntity(row.object))) reopen(f, row);
      db.raw.prepare('UPDATE facts SET superseded_by = NULL WHERE superseded_by = ?').run(f);
      report.facts += db.raw.prepare('DELETE FROM facts WHERE id = ?').run(f).changes;
      docs.push({ kind: 'fact', refId: f });
    }

    // Episodes.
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
      for (const s of ids(db.raw.prepare(`SELECT s.id FROM summaries s, episodes e WHERE e.id = ? AND s.suppressed = 0 AND ${COVERS}`).all(ep))) {
        stale.add(s);
      }
      report.episodes += db.raw.prepare('DELETE FROM episodes WHERE id = ?').run(ep).changes;
      docs.push({ kind: 'episode', refId: ep });
    }
    // Facts that kept other sources: flags from those sources only. One left with untrusted sources only no
    // longer outranks what it closed.
    for (const f of losing) {
      if (factIds.has(f)) continue;
      const row = factRow.get(f) as { subject: string; predicate: string } | undefined;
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
      if (row && wasTrusted.has(f) && !isTrusted(f)) reopen(f, row);
    }
    for (const r of relations.values()) {
      if (!entityIds.has(r.subject)) store.resettle(r.subject, r.predicate);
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
      report.activity += deleteActivity(db, 'started_at < ? AND ended_at > ?', [t.to, t.from], docs, report);
    }

    dropDocs(ctx, docs, report);
    stripForgottenRecalls(db);
    auditForget(db, by, targets, report);
  })();
  settleFiles(db);
  return report;
}

/**
 * The agent's forget: targets, the facts that rest only on them and the summaries holding them are hidden at once
 * (documents and vectors removed, the turn's messages out of the history) and purged after `GRACE_MS`, unless
 * `restoreForgotten(token)` comes first. The rows stay in the encrypted database meanwhile. Summaries and
 * activity cannot wait out a grace period: only the user's direct `forgetNow` forgets them.
 */
export function forgetLater(ctx: ForgetCtx, targets: ForgetTarget[], by: 'agent'): { report: ForgetReport; token: string } {
  const { db } = ctx;
  const deferred = targets.filter((t): t is Ref => t.kind === 'episode' || t.kind === 'fact' || t.kind === 'entity');
  if (deferred.length !== targets.length) throw new Error('forgetLater: only episodes, facts and entities can be forgotten later');
  const report = emptyReport();
  const refs: Ref[] = [];
  const summaries: SummaryDoc[] = [];
  const now = ctx.now();
  const at = now + GRACE_MS;
  prunePending(now);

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
    const summaryDocs = (covers: string, table: string, alias: string, id: string) =>
      db.raw
        .prepare(
          `SELECT d.ref_id AS refId, d.text, d.ts, d.local_only AS localOnly, d.tainted, s.created_at AS createdAt FROM memory_docs d
           JOIN summaries s ON d.kind = 'summary' AND d.ref_id = s.id, ${table} ${alias} WHERE ${alias}.id = ? AND ${covers}`,
        )
        .all(id) as SummaryDoc[];
    const hiddenEpisodes = refs.filter((r) => r.kind === 'episode').map((r) => r.id);
    for (const ep of hiddenEpisodes) {
      // Facts with no source left that is not being forgotten.
      const facts = ids(
        db.raw
          .prepare(
            `SELECT s.fact_id AS id FROM fact_sources s WHERE s.episode_id = ? AND NOT EXISTS (
               SELECT 1 FROM fact_sources o JOIN episodes e ON e.id = o.episode_id WHERE o.fact_id = s.fact_id AND e.forget_at IS NULL)`,
          )
          .all(ep),
      );
      for (const f of facts) hide('fact', f);
      summaries.push(...summaryDocs(COVERS, 'episodes', 'e', ep));
    }
    for (const r of refs) if (r.kind === 'fact') summaries.push(...summaryDocs(FACT_COVERS, 'facts', 'f', r.id));
    dropDocs(ctx, [...refs.map((r) => ({ kind: r.kind, refId: r.id })), ...summaries.map((d) => ({ kind: 'summary' as const, refId: d.refId }))], report);
    stripForgottenRecalls(db);
    auditForget(db, by, targets, report, 'grace');
  })();
  const token = randomBytes(8).toString('hex');
  pending.set(token, { refs, summaries, expiresAt: at });
  return { report, token };
}

/** Undoes a `forgetLater` batch within its grace period: rows shown again, documents re-indexed (embedded again). */
export function restoreForgotten(ctx: ForgetCtx, token: string): boolean {
  const batch = pending.get(token);
  if (!batch) return false;
  pending.delete(token);
  const store = new MemoryStore(ctx.db, ctx.now);
  const now = ctx.now();
  const restored = ctx.db.raw.transaction(() => {
    let n = 0;
    for (const r of batch.refs) {
      if (ctx.db.raw.prepare(`UPDATE ${TABLE[r.kind]} SET forget_at = NULL WHERE id = ? AND forget_at > ?`).run(r.id, now).changes === 0) continue;
      store.reindex(r.kind, r.id);
      n++;
    }
    // A summary comes back only while it still has content and holds no other episode or fact being forgotten. One
    // rewritten meanwhile (without the hidden episode) keeps its new text and is written again later.
    const showable = ctx.db.raw.prepare(
      `SELECT s.local_only AS localOnly FROM summaries s WHERE s.id = ? AND s.content != '' AND s.suppressed = 0
         AND NOT EXISTS (SELECT 1 FROM episodes e WHERE e.forget_at IS NOT NULL AND ${COVERS})
         AND NOT EXISTS (SELECT 1 FROM facts f WHERE f.forget_at IS NOT NULL AND ${FACT_COVERS})`,
    );
    const rewritten = ctx.db.raw.prepare('SELECT 1 FROM summaries WHERE id = ? AND created_at != ?');
    if (n > 0) {
      for (const d of batch.summaries) {
        if (rewritten.get(d.refId, d.createdAt)) ctx.db.raw.prepare('UPDATE summaries SET stale = 1 WHERE id = ? AND suppressed = 0').run(d.refId);
        else {
          // The policy may have re-flagged the summary during the grace period.
          const live = showable.get(d.refId) as { localOnly: number } | undefined;
          if (live) store.indexDoc('summary', d.refId, d.text, d.ts, { localOnly: d.localOnly === 1 || live.localOnly === 1, tainted: d.tainted === 1 });
        }
      }
      appendAudit(ctx.db, { actor: 'user', action: 'memory.restore', payload: { restored: n } });
    }
    return n;
  })();
  return restored > 0;
}

/** Purges every row whose grace period has ended, one target at a time: one failure does not hold back the rest. */
export function purgeDue(ctx: ForgetCtx): ForgetReport {
  const now = ctx.now();
  prunePending(now);
  const targets: Ref[] = (['episode', 'fact', 'entity'] as const).flatMap((kind) =>
    ids(ctx.db.raw.prepare(`SELECT id FROM ${TABLE[kind]} WHERE forget_at <= ?`).all(now)).map((id) => ({ kind, id })),
  );
  const total = emptyReport();
  for (const t of targets) {
    try {
      const r = forgetBatch(ctx, [t], 'purge');
      for (const k of Object.keys(total) as (keyof ForgetReport)[]) total[k] += r[k];
    } catch (e) {
      log.warn('memory purge failed:', `${t.kind}:${t.id}`, e instanceof Error ? e.name : 'error');
    }
  }
  if (targets.length > 0 || walRetry) settleFiles(ctx.db);
  return total;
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
    expireActivity(ctx, now, settings.activityRetentionDays);
  })();
  if (faded.length > 0) settleFiles(db);
  return faded.length;
}
