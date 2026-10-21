import { randomUUID } from 'node:crypto';
import type { EntityKind, EpisodeSource, FactLevel, MemoryItemKind } from '@ifa/protocol';
import { eq } from 'drizzle-orm';
import type { Db } from '../db/open.js';
import { entities, episodes, facts } from '../db/schema.js';
import type { TaintFlags } from '../legba/untrusted.js';
import { getSetting } from '../settings/store.js';
import { cleanText, normName } from './normalize.js';

export type EpisodeRow = typeof episodes.$inferSelect;
export type FactRow = typeof facts.$inferSelect;
export type EntityRow = typeof entities.$inferSelect;
export type ExtractionState = 'pending' | 'waiting_local' | 'done' | 'failed' | 'skipped';

/** The user's own entity: never deleted by forgetting or merging. */
export const SELF_ENTITY_ID = 'self';
const DEFAULT_ENTITY_IMPORTANCE = 0.5;

export interface NewEpisode {
  ts: number;
  endedAt: number;
  source: EpisodeSource;
  conversationId?: string | null;
  turnId?: string | null;
  messageRange?: { first: number; last: number } | null;
  title: string;
  content: string;
  importance: number;
  localOnly: boolean;
  tainted: boolean;
  extraction: 'pending' | 'skipped';
}

export interface NewEntity extends TaintFlags {
  name: string;
  kind: EntityKind;
  aliases: string[];
  seenAt: number;
}

export interface NewFact {
  subjectId: string;
  predicate: string;
  objectEntityId: string | null;
  objectValue: string | null;
  statement: string;
  level: FactLevel;
  exclusive: boolean;
  validFrom: number | null;
  validTo: number | null;
  confidence: number;
  importance: number;
  localOnly: boolean;
  tainted: boolean;
  extractor: string;
  episodeId: string;
}

/** Tables with access counters; summaries have none. */
const ACCESS_TABLE: Partial<Record<MemoryItemKind, string>> = { episode: 'episodes', fact: 'facts', entity: 'entities' };

/** Write path of the memory: episodes, entities, dated facts, mentions, links and searchable documents. */
export class MemoryStore {
  constructor(
    private readonly db: Db,
    private readonly now: () => number,
  ) {}

  createEpisode(e: NewEpisode): string {
    const id = randomUUID();
    const title = cleanText(e.title, 120);
    const content = cleanText(e.content, 16_000);
    this.db.raw.transaction(() => {
      this.db.raw
        .prepare(
          `INSERT INTO episodes (id, ts, ended_at, source, conversation_id, turn_id, first_message_id, last_message_id,
             title, content, importance, local_only, tainted, extraction, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        )
        .run(
          id,
          e.ts,
          e.endedAt,
          e.source,
          e.conversationId ?? null,
          e.turnId ?? null,
          e.messageRange?.first ?? null,
          e.messageRange?.last ?? null,
          title,
          content,
          e.importance,
          +e.localOnly,
          +e.tainted,
          e.extraction,
          this.now(),
        );
      this.indexDoc('episode', id, `${title}\n${content}`, e.ts, e);
    })();
    return id;
  }

  getEpisode(id: string): EpisodeRow | null {
    return this.db.orm.select().from(episodes).where(eq(episodes.id, id)).get() ?? null;
  }

  getFact(id: string): FactRow | null {
    return this.db.orm.select().from(facts).where(eq(facts.id, id)).get() ?? null;
  }

  getEntity(id: string): EntityRow | null {
    return this.db.orm.select().from(entities).where(eq(entities.id, id)).get() ?? null;
  }

  /** `failed`, or a retry (`retryAt`), counts one more extraction attempt. */
  setExtraction(id: string, state: ExtractionState, opts?: { retryAt?: number }): void {
    const retryAt = opts?.retryAt ?? null;
    const attempt = state === 'failed' || retryAt !== null ? 1 : 0;
    this.db.raw
      .prepare(
        'UPDATE episodes SET extraction = ?, next_attempt_at = ?, extraction_attempts = extraction_attempts + ? WHERE id = ?',
      )
      .run(state, retryAt, attempt, id);
  }

  /** Entity of this kind whose normalized name or alias is `nameNorm` (forgotten ones excluded); name matches first. */
  findEntity(nameNorm: string, kind: EntityKind): string | null {
    const row = this.db.raw
      .prepare(
        `SELECT id FROM entities
         WHERE kind = ? AND forget_at IS NULL
           AND (name_norm = ? OR id IN (SELECT entity_id FROM entity_aliases WHERE alias_norm = ?))
         ORDER BY name_norm = ? DESC, mention_count DESC LIMIT 1`,
      )
      .get(kind, nameNorm, nameNorm, nameNorm) as { id: string } | undefined;
    return row?.id ?? null;
  }

  insertEntity(c: NewEntity): string {
    return this.insertEntityWithId(randomUUID(), c);
  }

  /** Creates the user's own entity once, named from `user.first_name` (else « Moi »). */
  ensureSelf(): string {
    if (this.getEntity(SELF_ENTITY_ID)) return SELF_ENTITY_ID;
    const first = getSetting(this.db, 'user.first_name');
    const name = (typeof first === 'string' && cleanText(first, 120)) || 'Moi';
    return this.insertEntityWithId(SELF_ENTITY_ID, {
      name,
      kind: 'person',
      aliases: [],
      localOnly: false,
      tainted: false,
      seenAt: this.now(),
    });
  }

  /** New aliases come from a source with these flags; they are OR-ed into the entity. */
  addAliases(id: string, aliases: string[], flags: TaintFlags): void {
    this.db.raw.transaction(() => {
      const insert = this.db.raw.prepare(
        'INSERT OR IGNORE INTO entity_aliases (entity_id, alias, alias_norm) VALUES (?, ?, ?)',
      );
      for (const a of aliases) {
        const alias = cleanText(a, 120);
        const norm = normName(alias);
        if (norm) insert.run(id, alias, norm);
      }
      this.orFlags(id, flags);
      this.reindexEntity(id);
    })();
  }

  /** Flags are sticky: once seen in a local-only or untrusted source, the entity and its document stay so. */
  noteSeen(id: string, at: number, flags: TaintFlags): void {
    this.db.raw.transaction(() => {
      this.db.raw.prepare('UPDATE entities SET last_seen_at = max(last_seen_at, ?) WHERE id = ?').run(at, id);
      this.orFlags(id, flags);
      this.db.raw
        .prepare(
          `UPDATE memory_docs SET (local_only, tainted) = (SELECT local_only, tainted FROM entities WHERE id = ?)
           WHERE kind = 'entity' AND ref_id = ?`,
        )
        .run(id, id);
    })();
  }

  addFact(f: NewFact): { id: string; outcome: 'created' | 'corroborated'; superseded: string[] } {
    return this.db.raw.transaction(() => {
      const active = this.db.raw
        .prepare(
          `SELECT id, object_entity_id AS objectEntityId, object_value AS objectValue, valid_from AS validFrom,
             (user_edited OR EXISTS (SELECT 1 FROM fact_sources s JOIN episodes e ON e.id = s.episode_id
                                     WHERE s.fact_id = facts.id AND e.tainted = 0)) AS trusted
           FROM facts
           WHERE subject_id = ? AND predicate = ? AND status = 'active' AND forget_at IS NULL`,
        )
        .all(f.subjectId, f.predicate) as {
        id: string;
        objectEntityId: string | null;
        objectValue: string | null;
        validFrom: number | null;
        trusted: number;
      }[];
      const valueNorm = f.objectValue === null ? null : normName(f.objectValue);
      const sameObject = (r: (typeof active)[number]) =>
        f.objectEntityId !== null
          ? r.objectEntityId === f.objectEntityId
          : r.objectEntityId === null && r.objectValue !== null && normName(r.objectValue) === valueNorm;

      const same = active.find(sameObject);
      if (same) {
        const added = this.db.raw
          .prepare('INSERT OR IGNORE INTO fact_sources (fact_id, episode_id) VALUES (?, ?)')
          .run(same.id, f.episodeId).changes;
        // Only a new source episode corroborates; re-extracting the same episode changes nothing.
        if (added > 0) {
          this.db.raw
            .prepare(
              `UPDATE facts SET confidence = 1 - (1 - confidence) * (1 - 0.5 * ?),
                 local_only = local_only OR ?, tainted = tainted OR ? WHERE id = ?`,
            )
            .run(f.confidence, +f.localOnly, +f.tainted, same.id);
          this.db.raw
            .prepare(
              `UPDATE memory_docs SET local_only = local_only OR ?, tainted = tainted OR ?
               WHERE kind = 'fact' AND ref_id = ?`,
            )
            .run(+f.localOnly, +f.tainted, same.id);
        }
        return { id: same.id, outcome: 'corroborated' as const, superseded: [] };
      }

      const id = randomUUID();
      const now = this.now();
      // Trust comes from provenance (a clean source episode or a user edit), not from the sticky taint bit:
      // an untrusted fact never closes a trusted one; both stay active, the new one flagged tainted.
      const superseded = f.exclusive ? active.filter((r) => !f.tainted || !r.trusted) : [];
      // Closing never goes before the old fact's start, so no interval is inverted.
      const floor = Math.max(-Infinity, ...superseded.map((r) => r.validFrom ?? -Infinity));
      const validFrom = f.validFrom === null ? null : Math.max(f.validFrom, floor);
      const cut = Math.max(f.validFrom ?? now, floor);
      this.db.raw
        .prepare(
          `INSERT INTO facts (id, subject_id, predicate, object_entity_id, object_value, statement, level, exclusive,
             valid_from, valid_to, recorded_at, status, confidence, importance, local_only, tainted, extractor)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'active', ?, ?, ?, ?, ?)`,
        )
        .run(
          id,
          f.subjectId,
          f.predicate,
          f.objectEntityId,
          f.objectValue,
          f.statement,
          f.level,
          +f.exclusive,
          validFrom,
          f.validTo,
          now,
          f.confidence,
          f.importance,
          +f.localOnly,
          +f.tainted,
          f.extractor,
        );
      this.db.raw.prepare('INSERT INTO fact_sources (fact_id, episode_id) VALUES (?, ?)').run(id, f.episodeId);
      const close = this.db.raw.prepare(
        "UPDATE facts SET valid_to = ?, status = 'superseded', superseded_by = ? WHERE id = ?",
      );
      for (const old of superseded) close.run(cut, id, old.id);
      this.indexDoc('fact', id, f.statement, now, f);
      return { id, outcome: 'created' as const, superseded: superseded.map((r) => r.id) };
    })();
  }

  /** Links the episode to each entity and strengthens the co-mention edge of every pair. */
  addMentions(episodeId: string, entityIds: string[], at: number): void {
    const ids = [...new Set(entityIds)].sort();
    this.db.raw.transaction(() => {
      const link = this.db.raw.prepare(
        `INSERT INTO episode_entities (episode_id, entity_id, count) VALUES (?, ?, 1)
         ON CONFLICT (episode_id, entity_id) DO UPDATE SET count = count + 1`,
      );
      const count = this.db.raw.prepare('UPDATE entities SET mention_count = mention_count + 1 WHERE id = ?');
      const edge = this.db.raw.prepare(
        `INSERT INTO edges (a_id, b_id, kind, weight, first_at, last_at) VALUES (?, ?, 'co_mention', 1, ?, ?)
         ON CONFLICT (a_id, b_id, kind) DO UPDATE SET weight = weight + 1, last_at = excluded.last_at`,
      );
      for (const id of ids) {
        link.run(episodeId, id);
        count.run(id);
      }
      // `ids` is sorted, so a < b as the edges check requires.
      for (let i = 0; i < ids.length; i++) for (let j = i + 1; j < ids.length; j++) edge.run(ids[i], ids[j], at, at);
    })();
  }

  /** Upserts the searchable document of an item; a changed text must be embedded again. Returns its id. */
  indexDoc(kind: MemoryItemKind, refId: string, text: string, ts: number, flags: TaintFlags): number {
    const row = this.db.raw
      .prepare(
        `INSERT INTO memory_docs (kind, ref_id, text, ts, local_only, tainted) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (kind, ref_id) DO UPDATE SET text = excluded.text, ts = excluded.ts,
           local_only = excluded.local_only, tainted = excluded.tainted,
           embed_state = CASE WHEN memory_docs.text = excluded.text THEN memory_docs.embed_state ELSE 'pending' END
         RETURNING id`,
      )
      .get(kind, refId, text, ts, +flags.localOnly, +flags.tainted) as { id: number };
    return row.id;
  }

  /** Deletes documents; returns their ids so the caller can drop the matching vectors. */
  removeDocs(refs: { kind: MemoryItemKind; refId: string }[]): number[] {
    const del = this.db.raw.prepare('DELETE FROM memory_docs WHERE kind = ? AND ref_id = ? RETURNING id');
    return this.db.raw.transaction(() =>
      refs.flatMap((r) => (del.all(r.kind, r.refId) as { id: number }[]).map((d) => d.id)),
    )();
  }

  touch(refs: { kind: MemoryItemKind; id: string }[], at: number): void {
    this.db.raw.transaction(() => {
      for (const r of refs) {
        const table = ACCESS_TABLE[r.kind];
        if (!table) continue;
        this.db.raw
          .prepare(`UPDATE ${table} SET access_count = access_count + 1, last_access_at = ? WHERE id = ?`)
          .run(at, r.id);
      }
    })();
  }

  private insertEntityWithId(id: string, c: NewEntity): string {
    const name = cleanText(c.name, 120);
    const now = this.now();
    this.db.raw.transaction(() => {
      this.db.raw
        .prepare(
          `INSERT INTO entities (id, kind, name, name_norm, importance, first_seen_at, last_seen_at, created_at,
             updated_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        )
        .run(id, c.kind, name, normName(name), DEFAULT_ENTITY_IMPORTANCE, c.seenAt, c.seenAt, now, now);
      this.addAliases(id, c.aliases, c); // also indexes the entity document
    })();
    return id;
  }

  private orFlags(id: string, flags: TaintFlags): void {
    this.db.raw
      .prepare(
        'UPDATE entities SET local_only = local_only OR ?, tainted = tainted OR ?, updated_at = ? WHERE id = ?',
      )
      .run(+flags.localOnly, +flags.tainted, this.now(), id);
  }

  /** Entity document = name and aliases, flags from the entity row. */
  private reindexEntity(id: string): void {
    const e = this.getEntity(id);
    if (!e) return;
    const aliases = (
      this.db.raw.prepare('SELECT alias FROM entity_aliases WHERE entity_id = ? ORDER BY alias').all(id) as {
        alias: string;
      }[]
    ).map((a) => a.alias);
    this.indexDoc('entity', id, [e.name, ...aliases].join('\n'), e.firstSeenAt, e);
  }
}
