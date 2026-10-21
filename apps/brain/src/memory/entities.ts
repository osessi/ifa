import { ENTITY_KINDS, type EntityKind } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { normName } from './normalize.js';
import { MemoryStore, SELF_ENTITY_ID } from './store.js';
import { VectorIndex } from './vectors.js';

export type MergeReason = 'initials' | 'subset' | 'similar';

export interface EntityCandidate {
  name: string;
  kind: EntityKind;
  aliases: string[];
  localOnly: boolean;
  tainted: boolean;
  at: number;
}

const INITIALS_SCORE = 0.6;
/** Cosine similarity of two entity documents (name and aliases) above which they are suggested. */
const SIMILAR_MIN = 0.92;
const SIMILAR_K = 20;
const MAX_SUGGESTIONS = 10;

const tokens = (s: string): string[] => normName(s).split(' ').filter(Boolean);

/** `s` abbreviates `l`: each token of `s` is a token of `l` or the initials of the next ones, in order, at least one of them initials, covering ≥ 2 tokens. */
function abbreviates(s: string[], l: string[]): boolean {
  let i = 0;
  let initials = false;
  for (const t of s) {
    if (t === l[i]) i++;
    else if (i + t.length <= l.length && [...t].every((ch, k) => l[i + k]!.startsWith(ch))) {
      i += t.length;
      initials = true;
    } else return false;
  }
  return initials && i >= 2;
}

/** « JC » ↔ « Jean-Christophe Dupont », « JC Dupont » ↔ « Jean-Christophe Dupont »; one letter alone is not enough. */
export function initialsMatch(a: string, b: string): boolean {
  const [ta, tb] = [tokens(a), tokens(b)];
  return abbreviates(ta, tb) || abbreviates(tb, ta);
}

/** Every token of one name is a token of the other (« Jean-Christophe » ↔ « Jean-Christophe Dupont »). */
export function tokenSubset(a: string, b: string): boolean {
  const [sa, sb] = [new Set(tokens(a)), new Set(tokens(b))];
  if (sa.size === 0 || sb.size === 0) return false;
  const [small, big] = sa.size <= sb.size ? [sa, sb] : [sb, sa];
  return [...small].every((t) => big.has(t));
}

/**
 * Finds the entity this mention names or creates it and looks for merge suggestions. The mention's name
 * matches an entity's name or alias (same kind; `other` matches any kind). One of the mention's aliases
 * matches only when the two names agree (equal, token subset or initials): « Awa Diallo » (alias « Awa »)
 * never resolves to « Awa Traoré » (alias « Awa »); it becomes its own entity and a merge suggestion.
 * The source's flags are OR-ed into the entity. An untrusted source matches by its name only and adds no
 * aliases: aliases link names together, and untrusted text must never be able to tie one person to another.
 */
export function resolveEntity(store: MemoryStore, c: EntityCandidate): { id: string; created: boolean } {
  const nameNorm = normName(c.name);
  if (!nameNorm) throw new Error('resolveEntity: empty name');
  const aliases = c.tainted ? [] : c.aliases;
  const kinds: readonly EntityKind[] = c.kind === 'other' ? ['other', ...ENTITY_KINDS.filter((k) => k !== 'other')] : [c.kind, 'other'];
  const flags = { localOnly: c.localOnly, tainted: c.tainted };
  const agrees = (id: string) => {
    const e = store.getEntity(id)!;
    return e.nameNorm === nameNorm || tokenSubset(c.name, e.name) || initialsMatch(c.name, e.name);
  };
  let id = store.findEntity(nameNorm, kinds);
  let added = aliases;
  for (const a of id ? [] : aliases) {
    const norm = normName(a);
    const hit = norm ? store.findEntity(norm, kinds) : null;
    if (hit && agrees(hit)) {
      id = hit;
      // The name it was called by becomes an alias too.
      added = [c.name, ...aliases];
      break;
    }
  }
  if (id) {
    store.addAliases(id, added, flags);
    store.noteSeen(id, c.at, flags);
    return { id, created: false };
  }
  id = store.insertEntity({ name: c.name, kind: c.kind, aliases, ...flags, seenAt: c.at });
  detectMergeCandidates(store.db, id);
  return { id, created: true };
}

/**
 * Suggests merges of `entityId` with entities of the same kind: initials or token subset between their names
 * (between an alias and a name or alias: half the score), and, when its document has a vector, similar
 * documents. Pairs already known (pending, rejected) are skipped; at most MAX_SUGGESTIONS pending per
 * entity, best first. Never merges. Returns how many suggestions were added.
 */
export function detectMergeCandidates(db: Db, entityId: string): number {
  const e = db.raw.prepare('SELECT kind, name FROM entities WHERE id = ? AND forget_at IS NULL').get(entityId) as
    | { kind: EntityKind; name: string }
    | undefined;
  if (!e) return 0;
  return db.raw.transaction(() => {
    const known = new Set(
      (
        db.raw
          .prepare(
            `SELECT CASE WHEN entity_a = @id THEN entity_b ELSE entity_a END AS other FROM merge_candidates
             WHERE entity_a = @id OR entity_b = @id`,
          )
          .all({ id: entityId }) as { other: string }[]
      ).map((r) => r.other),
    );
    const pending = (
      db.raw
        .prepare("SELECT count(*) AS n FROM merge_candidates WHERE (entity_a = @id OR entity_b = @id) AND status = 'pending'")
        .get({ id: entityId }) as { n: number }
    ).n;
    const best = new Map<string, { score: number; reason: MergeReason }>();
    const offer = (other: string, score: number, reason: MergeReason) => {
      if (known.has(other) || (best.get(other)?.score ?? -1) >= score) return;
      best.set(other, { score: Math.min(1, Math.max(0, score)), reason });
    };

    // shortcut: compares with every entity of the kind in JS; index name tokens if this gets slow past ~10k.
    const aliasRows = db.raw
      .prepare(
        `SELECT a.entity_id AS id, a.alias FROM entity_aliases a JOIN entities x ON x.id = a.entity_id
         WHERE x.kind = ? AND x.forget_at IS NULL`,
      )
      .all(e.kind) as { id: string; alias: string }[];
    const aliasesOf = new Map<string, string[]>();
    for (const r of aliasRows) aliasesOf.set(r.id, [...(aliasesOf.get(r.id) ?? []), r.alias]);
    const mine = [e.name, ...(aliasesOf.get(entityId) ?? [])];
    const others = db.raw
      .prepare('SELECT id, name FROM entities WHERE kind = ? AND id <> ? AND forget_at IS NULL')
      .all(e.kind, entityId) as { id: string; name: string }[];
    for (const o of others) {
      const theirs = [o.name, ...(aliasesOf.get(o.id) ?? [])];
      mine.forEach((x, i) =>
        theirs.forEach((y, j) => {
          const factor = i === 0 && j === 0 ? 1 : 0.5;
          if (initialsMatch(x, y)) offer(o.id, INITIALS_SCORE * factor, 'initials');
          else if (tokenSubset(x, y)) {
            const [nx, ny] = [new Set(tokens(x)).size, new Set(tokens(y)).size];
            offer(o.id, (Math.min(nx, ny) / Math.max(nx, ny)) * factor, 'subset');
          }
        }),
      );
    }

    const index = new VectorIndex(db);
    const own = index.model()
      ? (db.raw
          .prepare(
            `SELECT v.embedding FROM memory_docs d JOIN memory_vec v ON v.doc_id = d.id
             WHERE d.kind = 'entity' AND d.ref_id = ?`,
          )
          .get(entityId) as { embedding: Buffer } | undefined)
      : undefined;
    if (own) {
      const v = new Float32Array(own.embedding.buffer, own.embedding.byteOffset, own.embedding.byteLength / 4);
      const ref = db.raw.prepare(
        `SELECT e.id FROM memory_docs d JOIN entities e ON e.id = d.ref_id
         WHERE d.id = ? AND d.kind = 'entity' AND e.kind = ? AND e.id <> ? AND e.forget_at IS NULL`,
      );
      for (const hit of index.knn(v, SIMILAR_K, { kinds: ['entity'] })) {
        const similarity = 1 - hit.distance;
        if (similarity < SIMILAR_MIN) break;
        const o = ref.get(hit.docId, e.kind, entityId) as { id: string } | undefined;
        if (o) offer(o.id, similarity, 'similar');
      }
    }

    const insert = db.raw.prepare(
      `INSERT OR IGNORE INTO merge_candidates (entity_a, entity_b, score, reason, status, created_at)
       VALUES (?, ?, ?, ?, 'pending', ?)`,
    );
    const now = Date.now();
    return [...best]
      .sort((x, y) => y[1].score - x[1].score)
      .slice(0, Math.max(0, MAX_SUGGESTIONS - pending))
      .reduce((n, [other, { score, reason }]) => {
        const [a, b] = entityId < other ? [entityId, other] : [other, entityId];
        return n + insert.run(a, b, score, reason, now).changes;
      }, 0);
  })();
}

interface EntityStats {
  id: string;
  kind: EntityKind;
  name: string;
  nameNorm: string;
  mentionCount: number;
  firstSeenAt: number;
  lastSeenAt: number;
  importance: number;
  pinned: number;
  userEdited: number;
  accessCount: number;
  lastAccessAt: number | null;
  localOnly: number;
  tainted: number;
}

interface FactRow {
  id: string;
  subjectId: string;
  predicate: string;
  objectEntityId: string | null;
  objectValue: string | null;
  confidence: number;
}

/**
 * Merges `dropId` into `keepId` on the user's decision: aliases (and the dropped name), facts (a fact that
 * becomes a duplicate is folded into its twin as a corroboration), mentions, edges and flags move to the
 * kept entity; the dropped entity, its document and its other suggestions are deleted. `self` is always kept.
 */
export function mergeEntities(db: Db, keepId: string, dropId: string, by: 'user'): void {
  if (dropId === SELF_ENTITY_ID) [keepId, dropId] = [dropId, keepId];
  db.raw.transaction(() => {
    const get = db.raw.prepare(
      `SELECT id, kind, name, name_norm AS nameNorm, mention_count AS mentionCount, first_seen_at AS firstSeenAt,
         last_seen_at AS lastSeenAt, importance, pinned, user_edited AS userEdited, access_count AS accessCount,
         last_access_at AS lastAccessAt, local_only AS localOnly, tainted
       FROM entities WHERE id = ? AND forget_at IS NULL`,
    );
    const keep = get.get(keepId) as EntityStats | undefined;
    const drop = get.get(dropId) as EntityStats | undefined;
    if (!keep || !drop || keepId === dropId) throw new Error('mergeEntities: two distinct live entities are needed');
    const store = new MemoryStore(db, Date.now);

    // Facts first: their foreign keys to entities do not cascade.
    const moved = db.raw
      .prepare('SELECT id FROM facts WHERE subject_id = ? OR object_entity_id = ?')
      .all(dropId, dropId) as { id: string }[];
    db.raw.prepare('UPDATE facts SET subject_id = ? WHERE subject_id = ?').run(keepId, dropId);
    db.raw.prepare('UPDATE facts SET object_entity_id = ? WHERE object_entity_id = ?').run(keepId, dropId);
    // A fact between the two entities would now be about the entity itself.
    for (const { id } of moved) {
      const loop = db.raw.prepare('SELECT 1 FROM facts WHERE id = ? AND subject_id = object_entity_id').get(id);
      if (loop) deleteFact(db, store, id);
      else foldDuplicate(db, store, id);
    }
    // Rivals of one relation now share a subject: settle them as if they had been written together.
    const touched = db.raw
      .prepare(
        `SELECT DISTINCT subject_id AS subjectId, predicate FROM facts
         WHERE id IN (SELECT value FROM json_each(?)) AND status = 'active'`,
      )
      .all(JSON.stringify(moved.map((m) => m.id))) as { subjectId: string; predicate: string }[];
    for (const t of touched) store.resettle(t.subjectId, t.predicate);

    db.raw
      .prepare(
        `INSERT INTO episode_entities (episode_id, entity_id, count)
         SELECT episode_id, ?, count FROM episode_entities WHERE entity_id = ?
         ON CONFLICT (episode_id, entity_id) DO UPDATE SET count = count + excluded.count`,
      )
      .run(keepId, dropId);
    db.raw
      .prepare(
        `INSERT INTO edges (a_id, b_id, kind, weight, first_at, last_at)
         SELECT min(@keep, other), max(@keep, other), kind, weight, first_at, last_at FROM
           (SELECT CASE WHEN a_id = @drop THEN b_id ELSE a_id END AS other, kind, weight, first_at, last_at
            FROM edges WHERE a_id = @drop OR b_id = @drop)
         WHERE other <> @keep
         ON CONFLICT (a_id, b_id, kind) DO UPDATE SET weight = weight + excluded.weight,
           first_at = min(first_at, excluded.first_at), last_at = max(last_at, excluded.last_at)`,
      )
      .run({ keep: keepId, drop: dropId });
    db.raw
      .prepare(
        `UPDATE entities SET mention_count = mention_count + ?, first_seen_at = min(first_seen_at, ?),
           last_seen_at = max(last_seen_at, ?), importance = max(importance, ?), pinned = pinned OR ?,
           user_edited = user_edited OR ?, access_count = access_count + ?,
           last_access_at = max(coalesce(last_access_at, ?), coalesce(?, last_access_at))
         WHERE id = ?`,
      )
      .run(
        drop.mentionCount,
        drop.firstSeenAt,
        drop.lastSeenAt,
        drop.importance,
        drop.pinned,
        drop.userEdited,
        drop.accessCount,
        drop.lastAccessAt,
        drop.lastAccessAt,
        keepId,
      );

    const aliases = (
      db.raw.prepare('SELECT alias FROM entity_aliases WHERE entity_id = ?').all(dropId) as { alias: string }[]
    ).map((a) => a.alias);
    // Re-indexes the kept entity's document and ORs the dropped entity's flags in (never into `self`).
    store.addAliases(
      keepId,
      [drop.name, ...aliases].filter((a) => normName(a) !== keep.nameNorm),
      { localOnly: drop.localOnly === 1, tainted: drop.tainted === 1 },
    );
    if (keep.kind === 'other' && drop.kind !== 'other') {
      db.raw.prepare('UPDATE entities SET kind = ? WHERE id = ?').run(drop.kind, keepId);
    }
    // The owner's « not the same » answers about the dropped entity still hold for the kept one.
    db.raw
      .prepare(
        `INSERT INTO merge_candidates (entity_a, entity_b, score, reason, status, created_at, resolved_at)
         SELECT min(@keep, other), max(@keep, other), score, reason, 'rejected', created_at, resolved_at FROM
           (SELECT CASE WHEN entity_a = @drop THEN entity_b ELSE entity_a END AS other, score, reason, created_at,
              resolved_at FROM merge_candidates WHERE status = 'rejected' AND (entity_a = @drop OR entity_b = @drop))
         WHERE other <> @keep
         ON CONFLICT (entity_a, entity_b) DO UPDATE SET status = 'rejected', resolved_at = excluded.resolved_at`,
      )
      .run({ keep: keepId, drop: dropId });
    // Deleting the document drops its vector (trigger); aliases, mentions, edges and suggestions cascade.
    store.removeDocs([{ kind: 'entity', refId: dropId }]);
    db.raw.prepare('DELETE FROM entities WHERE id = ?').run(dropId);
    appendAudit(db, { actor: by, action: 'memory.merge', payload: { keepId, dropId } });
    detectMergeCandidates(db, keepId);
  })();
}

/** Folds fact `id` into an active fact with the same subject, predicate and object, if there is one. */
function foldDuplicate(db: Db, store: MemoryStore, id: string): void {
  const f = db.raw
    .prepare(
      `SELECT id, subject_id AS subjectId, predicate, object_entity_id AS objectEntityId, object_value AS objectValue,
         confidence FROM facts WHERE id = ? AND status = 'active' AND forget_at IS NULL`,
    )
    .get(id) as FactRow | undefined;
  if (!f) return;
  const rivals = db.raw
    .prepare(
      `SELECT id, object_entity_id AS objectEntityId, object_value AS objectValue FROM facts
       WHERE subject_id = ? AND predicate = ? AND status = 'active' AND forget_at IS NULL AND id <> ?`,
    )
    .all(f.subjectId, f.predicate, id) as Pick<FactRow, 'id' | 'objectEntityId' | 'objectValue'>[];
  const twin = rivals.find((r) =>
    f.objectEntityId !== null
      ? r.objectEntityId === f.objectEntityId
      : r.objectEntityId === null && r.objectValue !== null && f.objectValue !== null && normName(r.objectValue) === normName(f.objectValue),
  );
  if (!twin) return;
  const [t, d] = [store.factTrust(twin.id)!, store.factTrust(id)!];
  if (!t.trusted && d.trusted) {
    // Trust now rests on the duplicate's clean sources: its dates replace the ones untrusted sources gave.
    db.raw
      .prepare('UPDATE facts SET valid_from = ?, valid_to = (SELECT valid_to FROM facts WHERE id = ?) WHERE id = ?')
      .run(d.start, id, twin.id);
  }
  db.raw
    .prepare('INSERT OR IGNORE INTO fact_sources (fact_id, episode_id) SELECT ?, episode_id FROM fact_sources WHERE fact_id = ?')
    .run(twin.id, id);
  db.raw
    .prepare(
      `UPDATE facts SET (confidence, importance, pinned, user_edited, local_only, tainted, access_count) =
         (SELECT 1 - (1 - facts.confidence) * (1 - 0.5 * d.confidence), max(facts.importance, d.importance),
            facts.pinned OR d.pinned, facts.user_edited OR d.user_edited, facts.local_only OR d.local_only,
            facts.tainted OR d.tainted, facts.access_count + d.access_count
          FROM facts d WHERE d.id = ?)
       WHERE id = ?`,
    )
    .run(id, twin.id);
  db.raw
    .prepare(
      `UPDATE memory_docs SET (local_only, tainted) = (SELECT local_only, tainted FROM facts WHERE id = ?)
       WHERE kind = 'fact' AND ref_id = ?`,
    )
    .run(twin.id, twin.id);
  deleteFact(db, store, id, twin.id);
}

/** Deletes a fact and its document; facts it had superseded point to `replacement`. */
function deleteFact(db: Db, store: MemoryStore, id: string, replacement: string | null = null): void {
  db.raw.prepare('UPDATE facts SET superseded_by = ? WHERE superseded_by = ?').run(replacement, id);
  store.removeDocs([{ kind: 'fact', refId: id }]);
  db.raw.prepare('DELETE FROM facts WHERE id = ?').run(id);
}

/** The owner said these are not the same: the pair is never suggested again. */
export function rejectMerge(db: Db, candidateId: number): boolean {
  return (
    db.raw
      .prepare("UPDATE merge_candidates SET status = 'rejected', resolved_at = ? WHERE id = ? AND status = 'pending'")
      .run(Date.now(), candidateId).changes > 0
  );
}

export interface PendingMerge {
  id: number;
  a: string;
  b: string;
  score: number;
  reason: MergeReason;
  /** The side was seen in untrusted content: the owner should know before merging. */
  aTainted: boolean;
  bTainted: boolean;
}

export function pendingMerges(db: Db): PendingMerge[] {
  const rows = db.raw
    .prepare(
      `SELECT m.id, m.entity_a AS a, m.entity_b AS b, m.score, m.reason, ea.tainted AS aTainted,
         eb.tainted AS bTainted
       FROM merge_candidates m JOIN entities ea ON ea.id = m.entity_a JOIN entities eb ON eb.id = m.entity_b
       WHERE m.status = 'pending' AND ea.forget_at IS NULL AND eb.forget_at IS NULL
       ORDER BY m.score DESC, m.id`,
    )
    .all() as (Omit<PendingMerge, 'aTainted' | 'bTainted'> & { aTainted: number; bTainted: number })[];
  return rows.map((r) => ({ ...r, aTainted: r.aTainted === 1, bTainted: r.bTainted === 1 }));
}
