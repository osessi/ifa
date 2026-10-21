import { randomUUID } from 'node:crypto';
import type { EntityKind, EpisodeSource, FactLevel, MemoryItemKind } from '@ifa/protocol';
import { eq } from 'drizzle-orm';
import type { Db } from '../db/open.js';
import { entities, episodes, facts } from '../db/schema.js';
import type { TaintFlags } from '../legba/untrusted.js';
import { getSetting } from '../settings/store.js';
import { cleanText, normName, normPredicate } from './normalize.js';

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

/** An active fact of the same subject and predicate. `start` = valid_from, else its earliest source episode. */
interface Rival {
  id: string;
  objectEntityId: string | null;
  objectValue: string | null;
  start: number;
  exclusive: boolean;
  /** Provenance: user-edited, or one live (not forgotten) untainted source episode. Not the sticky taint bit. */
  trusted: boolean;
}

/**
 * Where an exclusive fact fits among the active rivals of its relation. Trust outranks dates: a trusted fact
 * closes every untrusted rival, an untrusted one never closes a trusted rival (they stay side by side until
 * trusted evidence settles them). Within one trust level the latest start wins (a tie goes to `x`, the fact
 * being written): a later rival makes `x` historical, otherwise `x` closes the earlier rivals.
 */
function settle(x: { start: number; trusted: boolean }, rivals: Rival[]): { successor: Rival | null; closes: Rival[] } {
  const peers = rivals.filter((r) => r.trusted === x.trusted);
  const successor = peers.filter((r) => r.start > x.start).sort((a, b) => a.start - b.start)[0] ?? null;
  if (successor) return { successor, closes: [] };
  return { successor: null, closes: rivals.filter((r) => (x.trusted && !r.trusted) || (r.trusted === x.trusted && r.start <= x.start)) };
}

const RIVAL_COLUMNS = `id, object_entity_id AS objectEntityId, object_value AS objectValue, exclusive,
  coalesce(valid_from,
    (SELECT min(e.ts) FROM fact_sources s JOIN episodes e ON e.id = s.episode_id
     WHERE s.fact_id = facts.id AND e.forget_at IS NULL),
    recorded_at) AS start,
  (user_edited OR EXISTS (SELECT 1 FROM fact_sources s JOIN episodes e ON e.id = s.episode_id
     WHERE s.fact_id = facts.id AND e.tainted = 0 AND e.forget_at IS NULL)) AS trusted`;
type RivalRow = Omit<Rival, 'trusted' | 'exclusive'> & { trusted: number; exclusive: number };
const toRival = (r: RivalRow): Rival => ({ ...r, trusted: r.trusted === 1, exclusive: r.exclusive === 1 });

/** Write path of the memory: episodes, entities, dated facts, mentions, links and searchable documents. */
export class MemoryStore {
  constructor(
    readonly db: Db,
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

  /**
   * Entity of one of these kinds (the first one preferred) whose normalized name, else alias, is `nameNorm`
   * (forgotten ones excluded). Two indexed lookups.
   */
  findEntity(nameNorm: string, kind: EntityKind | readonly EntityKind[]): string | null {
    const kinds = typeof kind === 'string' ? [kind] : kind;
    const marks = kinds.map(() => '?').join(', ');
    const byName = this.db.raw
      .prepare(
        `SELECT id FROM entities WHERE kind IN (${marks}) AND name_norm = ? AND forget_at IS NULL
         ORDER BY kind = ? DESC, mention_count DESC LIMIT 1`,
      )
      .get(...kinds, nameNorm, kinds[0]) as { id: string } | undefined;
    if (byName) return byName.id;
    const byAlias = this.db.raw
      .prepare(
        `SELECT e.id FROM entity_aliases a JOIN entities e ON e.id = a.entity_id
         WHERE a.alias_norm = ? AND e.kind IN (${marks}) AND e.forget_at IS NULL
         ORDER BY e.kind = ? DESC, e.mention_count DESC LIMIT 1`,
      )
      .get(nameNorm, ...kinds, kinds[0]) as { id: string } | undefined;
    return byAlias?.id ?? null;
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
      this.orFlags(id, flags);
      if (this.insertAliases(id, aliases) > 0) this.reindexEntity(id);
      else this.syncEntityDocFlags(id);
    })();
  }

  /** Flags are sticky: once seen in a local-only or untrusted source, the entity and its document stay so. */
  noteSeen(id: string, at: number, flags: TaintFlags): void {
    this.db.raw.transaction(() => {
      this.db.raw.prepare('UPDATE entities SET last_seen_at = max(last_seen_at, ?) WHERE id = ?').run(at, id);
      this.orFlags(id, flags);
      this.syncEntityDocFlags(id);
    })();
  }

  /**
   * Adds a fact from one source episode, or corroborates the same active fact. Flags are those of the call
   * OR-ed with the episode's; a start that is not given defaults to the episode time. Exclusive relations
   * are settled by `settle`; a fact already ended (`validTo <= now`) is stored inactive and settles nothing.
   */
  addFact(f: NewFact): { id: string; outcome: 'created' | 'corroborated'; superseded: string[] } {
    return this.db.raw.transaction(() => {
      const ep = this.db.raw
        .prepare('SELECT ts, tainted, local_only AS localOnly FROM episodes WHERE id = ?')
        .get(f.episodeId) as { ts: number; tainted: number; localOnly: number } | undefined;
      if (!ep) throw new Error('addFact: unknown source episode');
      const flags = { tainted: f.tainted || ep.tainted === 1, localOnly: f.localOnly || ep.localOnly === 1 };
      if (f.level === 'procedural' && flags.tainted) throw new Error('addFact: procedural fact from an untrusted source');
      if (f.validFrom !== null && f.validTo !== null && f.validTo < f.validFrom) {
        throw new Error('addFact: validTo before validFrom');
      }
      // Untrusted content never dates a fact after the moment it was seen.
      const cap = (t: number | null) => (t !== null && flags.tainted ? Math.min(t, ep.ts) : t);
      const validFrom = cap(f.validFrom);
      const givenTo = cap(f.validTo);
      const predicate = normPredicate(f.predicate);
      const statement = cleanText(f.statement, 300);
      const objectValue = f.objectValue === null ? null : cleanText(f.objectValue, 300);
      const now = this.now();
      const ended = givenTo !== null && givenTo <= now;

      const rivals = this.activeFacts(f.subjectId, predicate);
      const valueNorm = objectValue === null ? null : normName(objectValue);
      const same = ended
        ? undefined
        : rivals.find((r) =>
            f.objectEntityId !== null
              ? r.objectEntityId === f.objectEntityId
              : r.objectEntityId === null && r.objectValue !== null && normName(r.objectValue) === valueNorm,
          );

      if (same) {
        const added = this.db.raw
          .prepare('INSERT OR IGNORE INTO fact_sources (fact_id, episode_id) VALUES (?, ?)')
          .run(same.id, f.episodeId).changes;
        // Only a new source episode corroborates; re-extracting the same episode changes nothing.
        if (added === 0) return { id: same.id, outcome: 'corroborated' as const, superseded: [] };
        const upgrade = same.exclusive && !same.trusted && !flags.tainted;
        this.db.raw
          .prepare(
            `UPDATE facts SET confidence = 1 - (1 - confidence) * (1 - 0.5 * ?),
               local_only = local_only OR ?, tainted = tainted OR ? WHERE id = ?`,
          )
          .run(f.confidence, +flags.localOnly, +flags.tainted, same.id);
        if (upgrade) {
          // Trust now rests on this clean source: its dates replace the ones the untrusted sources gave.
          this.db.raw
            .prepare('UPDATE facts SET valid_from = ?, valid_to = ? WHERE id = ?')
            .run(validFrom ?? ep.ts, givenTo, same.id);
        } else if (!flags.tainted && validFrom !== null) {
          this.db.raw
            .prepare(
              `UPDATE facts SET valid_from = ? WHERE id = ? AND valid_from IS NULL AND (valid_to IS NULL OR ? <= valid_to)`,
            )
            .run(validFrom, same.id, validFrom);
        }
        this.db.raw
          .prepare(
            `UPDATE memory_docs SET local_only = local_only OR ?, tainted = tainted OR ?
             WHERE kind = 'fact' AND ref_id = ?`,
          )
          .run(+flags.localOnly, +flags.tainted, same.id);
        if (!upgrade) return { id: same.id, outcome: 'corroborated' as const, superseded: [] };
        // A clean source just made this fact trusted: settle it against its rivals again.
        const now2 = this.activeFacts(f.subjectId, predicate);
        const me = now2.find((r) => r.id === same.id)!;
        const { successor, closes } = settle(me, now2.filter((r) => r.id !== same.id));
        if (successor) this.closeFact(me.id, successor.start, successor.id);
        for (const c of closes) this.closeFact(c.id, me.start, me.id);
        return { id: same.id, outcome: 'corroborated' as const, superseded: closes.map((c) => c.id) };
      }

      const id = randomUUID();
      const start = validFrom ?? ep.ts;
      let validTo = givenTo;
      let supersededBy: string | null = null;
      let closes: Rival[] = [];
      if (f.exclusive && !ended) {
        const placed = settle({ start, trusted: !flags.tainted }, rivals);
        if (placed.successor) {
          // Historical: it ended when the later fact began, unless it was said to end earlier.
          validTo = Math.min(validTo ?? placed.successor.start, placed.successor.start);
          supersededBy = placed.successor.id;
        }
        closes = placed.closes;
      }
      const status = ended || supersededBy !== null ? 'superseded' : 'active';
      this.db.raw
        .prepare(
          `INSERT INTO facts (id, subject_id, predicate, object_entity_id, object_value, statement, level, exclusive,
             valid_from, valid_to, recorded_at, status, superseded_by, confidence, importance, local_only, tainted,
             extractor)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        )
        .run(
          id,
          f.subjectId,
          predicate,
          f.objectEntityId,
          objectValue,
          statement,
          f.level,
          +f.exclusive,
          validFrom,
          validTo,
          now,
          status,
          supersededBy,
          f.confidence,
          f.importance,
          +flags.localOnly,
          +flags.tainted,
          f.extractor,
        );
      this.db.raw.prepare('INSERT INTO fact_sources (fact_id, episode_id) VALUES (?, ?)').run(id, f.episodeId);
      for (const c of closes) this.closeFact(c.id, start, id);
      this.indexDoc('fact', id, statement, now, flags);
      return { id, outcome: 'created' as const, superseded: closes.map((c) => c.id) };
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

  /**
   * Upserts the searchable document of an item; a changed text must be embedded again. Returns its id.
   * `flags` must be the item row's own flags: the document mirrors them for recall filtering.
   */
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

  /** Start (valid_from, else earliest live source) and provenance trust of a fact; `null` if it is gone. */
  factTrust(id: string): { start: number; trusted: boolean } | null {
    const r = this.db.raw.prepare(`SELECT ${RIVAL_COLUMNS} FROM facts WHERE id = ?`).get(id) as RivalRow | undefined;
    return r ? { start: r.start, trusted: r.trusted === 1 } : null;
  }

  /**
   * Settles the active facts of one relation again (after a merge brought rivals together), with the same
   * rules as `addFact`: each exclusive fact either yields to a later peer or closes what it outranks.
   * Returns the ids it closed.
   */
  resettle(subjectId: string, predicate: string): string[] {
    return this.db.raw.transaction(() => {
      const closed: string[] = [];
      // Each round closes at least one active fact, so this ends.
      for (;;) {
        const rivals = this.activeFacts(subjectId, predicate);
        const round = rivals
          .filter((x) => x.exclusive)
          .map((x) => ({ x, ...settle(x, rivals.filter((r) => r.id !== x.id)) }))
          .find((s) => s.successor || s.closes.length > 0);
        if (!round) return closed;
        if (round.successor) {
          this.closeFact(round.x.id, round.successor.start, round.successor.id);
          closed.push(round.x.id);
        } else {
          for (const c of round.closes) this.closeFact(c.id, round.x.start, round.x.id);
          closed.push(...round.closes.map((c) => c.id));
        }
      }
    })();
  }

  /** Rebuilds the document of an episode, fact or entity from its row (after a restore); no-op if it is gone. */
  reindex(kind: 'episode' | 'fact' | 'entity', id: string): void {
    if (kind === 'entity') return this.reindexEntity(id);
    if (kind === 'episode') {
      const e = this.getEpisode(id);
      if (e) this.indexDoc('episode', id, e.content ? `${e.title}\n${e.content}` : e.title, e.ts, e);
      return;
    }
    const f = this.getFact(id);
    if (f) this.indexDoc('fact', id, f.statement, f.recordedAt, f);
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
      this.orFlags(id, c);
      this.insertAliases(id, c.aliases);
      this.reindexEntity(id);
    })();
    return id;
  }

  private insertAliases(id: string, aliases: string[]): number {
    const insert = this.db.raw.prepare(
      'INSERT OR IGNORE INTO entity_aliases (entity_id, alias, alias_norm) VALUES (?, ?, ?)',
    );
    let added = 0;
    for (const a of aliases) {
      const alias = cleanText(a, 120);
      const norm = normName(alias);
      if (norm) added += insert.run(id, alias, norm).changes;
    }
    return added;
  }

  /** The user's own entity never becomes local-only or tainted: it is in every conversation. */
  private orFlags(id: string, flags: TaintFlags): void {
    if (id === SELF_ENTITY_ID) return;
    this.db.raw
      .prepare(
        'UPDATE entities SET local_only = local_only OR ?, tainted = tainted OR ?, updated_at = ? WHERE id = ?',
      )
      .run(+flags.localOnly, +flags.tainted, this.now(), id);
  }

  private syncEntityDocFlags(id: string): void {
    this.db.raw
      .prepare(
        `UPDATE memory_docs SET (local_only, tainted) = (SELECT local_only, tainted FROM entities WHERE id = ?)
         WHERE kind = 'entity' AND ref_id = ?`,
      )
      .run(id, id);
  }

  private activeFacts(subjectId: string, predicate: string): Rival[] {
    const rows = this.db.raw
      .prepare(
        `SELECT ${RIVAL_COLUMNS} FROM facts
         WHERE subject_id = ? AND predicate = ? AND status = 'active' AND forget_at IS NULL`,
      )
      .all(subjectId, predicate) as RivalRow[];
    return rows.map(toRival);
  }

  /** Ends a fact at `at` in favour of `by`: never later than an end it already had, never before its start. */
  private closeFact(id: string, at: number, by: string): void {
    this.db.raw
      .prepare(
        `UPDATE facts SET status = 'superseded', superseded_by = ?,
           valid_to = max(coalesce(valid_from, ?), min(coalesce(valid_to, ?), ?)) WHERE id = ?`,
      )
      .run(by, at, at, at, id);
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
