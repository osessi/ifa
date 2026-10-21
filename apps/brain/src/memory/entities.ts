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
 * Finds the entity this mention names (exact normalized name or alias, same kind; `other` matches any kind)
 * or creates it and looks for merge suggestions. The source's flags are OR-ed into the entity. An untrusted
 * source matches by its name only and adds no aliases: aliases link names together, and untrusted text must
 * never be able to tie one person to another.
 */
export function resolveEntity(store: MemoryStore, c: EntityCandidate): { id: string; created: boolean } {
  if (!normName(c.name)) throw new Error('resolveEntity: empty name');
  const aliases = c.tainted ? [] : c.aliases;
  const kinds: readonly EntityKind[] = c.kind === 'other' ? ['other', ...ENTITY_KINDS.filter((k) => k !== 'other')] : [c.kind, 'other'];
  const flags = { localOnly: c.localOnly, tainted: c.tainted };
  for (const n of [c.name, ...aliases]) {
    const norm = normName(n);
    const id = norm ? store.findEntity(norm, kinds) : null;
    if (!id) continue;
    store.addAliases(id, aliases, flags);
    store.noteSeen(id, c.at, flags);
    return { id, created: false };
  }
  const id = store.insertEntity({ name: c.name, kind: c.kind, aliases, ...flags, seenAt: c.at });
  detectMergeCandidates(store.db, id);
  return { id, created: true };
}

/**
 * Suggests merges of `entityId` with entities of the same kind: initials, token subset, and, when its
 * document has a vector, similar documents. Inserts each pair once (ordered ids); never merges.
 * Returns how many suggestions were added.
 */
export function detectMergeCandidates(db: Db, entityId: string): number {
  const e = db.raw.prepare('SELECT kind, name FROM entities WHERE id = ? AND forget_at IS NULL').get(entityId) as
    | { kind: EntityKind; name: string }
    | undefined;
  if (!e) return 0;
  const insert = db.raw.prepare(
    `INSERT OR IGNORE INTO merge_candidates (entity_a, entity_b, score, reason, status, created_at)
     VALUES (?, ?, ?, ?, 'pending', ?)`,
  );
  const now = Date.now();
  const suggest = (other: string, score: number, reason: MergeReason) => {
    const [a, b] = entityId < other ? [entityId, other] : [other, entityId];
    return insert.run(a, b, Math.min(1, Math.max(0, score)), reason, now).changes;
  };
  return db.raw.transaction(() => {
    let added = 0;
    // shortcut: compares with every entity of the kind in JS; index name tokens if this gets slow past ~10k.
    const others = db.raw
      .prepare('SELECT id, name FROM entities WHERE kind = ? AND id <> ? AND forget_at IS NULL')
      .all(e.kind, entityId) as { id: string; name: string }[];
    for (const o of others) {
      if (initialsMatch(e.name, o.name)) added += suggest(o.id, INITIALS_SCORE, 'initials');
      else if (tokenSubset(e.name, o.name)) {
        const [na, nb] = [new Set(tokens(e.name)).size, new Set(tokens(o.name)).size];
        added += suggest(o.id, Math.min(na, nb) / Math.max(na, nb), 'subset');
      }
    }
    const index = new VectorIndex(db);
    if (index.model()) {
      const own = db.raw
        .prepare(
          `SELECT v.embedding FROM memory_docs d JOIN memory_vec v ON v.doc_id = d.id
           WHERE d.kind = 'entity' AND d.ref_id = ?`,
        )
        .get(entityId) as { embedding: Buffer } | undefined;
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
          if (o) added += suggest(o.id, similarity, 'similar');
        }
      }
    }
    return added;
  })();
}

interface EntityStats {
  id: string;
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
      `SELECT id, name, name_norm AS nameNorm, mention_count AS mentionCount, first_seen_at AS firstSeenAt,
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
    for (const { id } of moved) foldDuplicate(db, store, id);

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
    // Deleting the document drops its vector (trigger); aliases, mentions, edges and suggestions cascade.
    store.removeDocs([{ kind: 'entity', refId: dropId }]);
    db.raw.prepare('DELETE FROM entities WHERE id = ?').run(dropId);
    appendAudit(db, { actor: by, action: 'memory.merge', payload: { keepId, dropId } });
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
  db.raw.prepare('UPDATE facts SET superseded_by = ? WHERE superseded_by = ?').run(twin.id, id);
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

export function pendingMerges(db: Db): { id: number; a: string; b: string; score: number; reason: MergeReason }[] {
  return db.raw
    .prepare(
      `SELECT m.id, m.entity_a AS a, m.entity_b AS b, m.score, m.reason FROM merge_candidates m
       JOIN entities ea ON ea.id = m.entity_a JOIN entities eb ON eb.id = m.entity_b
       WHERE m.status = 'pending' AND ea.forget_at IS NULL AND eb.forget_at IS NULL
       ORDER BY m.score DESC, m.id`,
    )
    .all() as { id: number; a: string; b: string; score: number; reason: MergeReason }[];
}
