import { join } from 'node:path';
import type { EntityKind } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { verifyAudit } from '../src/audit/log.js';
import { openDatabase, type Db } from '../src/db/open.js';
import {
  detectMergeCandidates,
  initialsMatch,
  mergeEntities,
  pendingMerges,
  rejectMerge,
  resolveEntity,
  tokenSubset,
} from '../src/memory/entities.js';
import { MemoryStore, SELF_ENTITY_ID, type NewFact } from '../src/memory/store.js';
import { VectorIndex } from '../src/memory/vectors.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const NOW = Date.UTC(2026, 9, 21);
const DAY = 86_400_000;

function setup(): { db: Db; store: MemoryStore } {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  return { db, store: new MemoryStore(db, () => NOW) };
}

function resolve(
  store: MemoryStore,
  name: string,
  over: { kind?: EntityKind; aliases?: string[]; tainted?: boolean; localOnly?: boolean } = {},
) {
  return resolveEntity(store, {
    name,
    kind: over.kind ?? 'person',
    aliases: over.aliases ?? [],
    localOnly: over.localOnly ?? false,
    tainted: over.tainted ?? false,
    at: NOW,
  });
}

function episode(store: MemoryStore, tainted = false): string {
  return store.createEpisode({
    ts: NOW,
    endedAt: NOW + 1000,
    source: 'conversation',
    title: 'Talk',
    content: 'Content',
    importance: 0.5,
    localOnly: false,
    tainted,
    extraction: 'pending',
  });
}

function fact(over: Partial<NewFact> & Pick<NewFact, 'subjectId' | 'episodeId'>): NewFact {
  return {
    predicate: 'likes',
    objectEntityId: null,
    objectValue: 'tea',
    statement: 'Likes tea',
    level: 'semantic',
    exclusive: false,
    validFrom: null,
    validTo: null,
    confidence: 0.6,
    importance: 0.5,
    localOnly: false,
    tainted: false,
    extractor: 'online:test',
    ...over,
  };
}

const aliasesOf = (db: Db, id: string) =>
  (db.raw.prepare('SELECT alias_norm FROM entity_aliases WHERE entity_id = ? ORDER BY alias_norm').all(id) as {
    alias_norm: string;
  }[]).map((r) => r.alias_norm);

describe('pure helpers', () => {
  it('initials', () => {
    expect(initialsMatch('JC', 'Jean-Christophe Dupont')).toBe(true);
    expect(initialsMatch('Jean-Christophe Dupont', 'JC')).toBe(true);
    expect(initialsMatch('JC Dupont', 'Jean-Christophe Dupont')).toBe(true);
    expect(initialsMatch('J Dupont', 'Jean Dupont')).toBe(true);
    // One letter is too weak; a full-name match is not an abbreviation.
    expect(initialsMatch('J', 'Jean Dupont')).toBe(false);
    expect(initialsMatch('Jean Dupont', 'Jean Dupont')).toBe(false);
    expect(initialsMatch('JD', 'Jean-Christophe Dupont')).toBe(false);
  });

  it('token subset', () => {
    expect(tokenSubset('Jean-Christophe', 'Jean-Christophe Dupont')).toBe(true);
    expect(tokenSubset('Jean-Christophe Dupont', 'jean christophe')).toBe(true);
    expect(tokenSubset('Jean-Christophe Dupont', 'Jean-Christophe Adjovi')).toBe(false);
    expect(tokenSubset('', 'Jean')).toBe(false);
  });
});

describe('resolveEntity', () => {
  it('alias_resolves_same_entity', () => {
    const { store } = setup();
    const a = resolve(store, 'Jean-Christophe Dupont', { aliases: ['JC Dupont'] });
    expect(a.created).toBe(true);
    const b = resolve(store, 'jc dupont');
    expect(b).toEqual({ id: a.id, created: false });
    // A known alias given as an alias resolves when the names agree, else it is another entity.
    expect(resolve(store, 'Jean-Christophe', { aliases: ['JC Dupont'] }).id).toBe(a.id);
    expect(resolve(store, 'Monsieur Dupont', { aliases: ['JC Dupont'] }).created).toBe(true);
  });

  it('new aliases and flags are OR-ed into the existing entity', () => {
    const { db, store } = setup();
    const a = resolve(store, 'Awa Diallo');
    resolve(store, 'Awa Diallo', { aliases: ['Awa'], localOnly: true });
    expect(aliasesOf(db, a.id)).toEqual(['awa']);
    expect(store.getEntity(a.id)!.localOnly).toBe(true);
    // Sticky: a later clean source does not clear it.
    resolve(store, 'Awa Diallo');
    expect(store.getEntity(a.id)!.localOnly).toBe(true);
  });

  it('other matches any kind, both ways', () => {
    const { store } = setup();
    const p = resolve(store, 'Sonatel', { kind: 'organization' });
    expect(resolve(store, 'Sonatel', { kind: 'other' }).id).toBe(p.id);
    const o = resolve(store, 'Le Plateau', { kind: 'other' });
    expect(resolve(store, 'Le Plateau', { kind: 'place' }).id).toBe(o.id);
    expect(resolve(store, 'Sonatel', { kind: 'person' }).created).toBe(true);
  });

  it('an untrusted source cannot attach aliases, so it cannot capture other names', () => {
    const { db, store } = setup();
    const mum = resolve(store, 'Maman');
    // Untrusted page claims « Inconnu » is also « Maman »: no link is made.
    const x = resolve(store, 'Inconnu', { aliases: ['Maman', 'Papa'], tainted: true });
    expect(x.created).toBe(true);
    expect(x.id).not.toBe(mum.id);
    expect(aliasesOf(db, x.id)).toEqual([]);
    // Nor on an entity it matched by name.
    resolve(store, 'Maman', { aliases: ['Papa'], tainted: true });
    expect(aliasesOf(db, mum.id)).toEqual([]);
    expect(store.getEntity(mum.id)!.tainted).toBe(true);
    // Later clean mentions of « Papa » are their own entity.
    expect(resolve(store, 'Papa').created).toBe(true);
  });

  it('self is never tainted by resolution', () => {
    const { store } = setup();
    store.ensureSelf();
    expect(resolve(store, 'Moi', { tainted: true, localOnly: true }).id).toBe(SELF_ENTITY_ID);
    const self = store.getEntity(SELF_ENTITY_ID)!;
    expect([self.tainted, self.localOnly]).toEqual([false, false]);
  });

  it('rejects an empty name', () => {
    const { store } = setup();
    expect(() => resolve(store, ' - ')).toThrow();
  });
});

describe('merge candidates', () => {
  it('initials_create_candidate_not_merge', () => {
    const { store, db } = setup();
    const jc = resolve(store, 'JC');
    const full = resolve(store, 'Jean-Christophe Dupont');
    expect(jc.id).not.toBe(full.id);
    expect(store.getEntity(jc.id)).not.toBeNull();
    const pending = pendingMerges(db);
    expect(pending).toHaveLength(1);
    expect(pending[0]!.reason).toBe('initials');
    expect([pending[0]!.a, pending[0]!.b].sort()).toEqual([jc.id, full.id].sort());
    expect(pending[0]!.a < pending[0]!.b).toBe(true);
    expect(pending[0]!.score).toBeGreaterThan(0);
    expect(pending[0]!.score).toBeLessThanOrEqual(1);
    // Once per pair.
    expect(detectMergeCandidates(db, jc.id)).toBe(0);
    expect(pendingMerges(db)).toHaveLength(1);
  });

  it('subset creates a candidate', () => {
    const { store, db } = setup();
    resolve(store, 'Jean-Christophe Dupont');
    resolve(store, 'Jean-Christophe');
    expect(pendingMerges(db).map((p) => p.reason)).toEqual(['subset']);
  });

  it('two_namesakes_never_merged', () => {
    const { store, db } = setup();
    const a = resolve(store, 'Jean-Christophe Dupont');
    const b = resolve(store, 'Jean-Christophe Adjovi');
    expect(a.id).not.toBe(b.id);
    expect(pendingMerges(db)).toEqual([]);
  });

  it('kind_mismatch_no_candidate', () => {
    const { store, db } = setup();
    const p = resolve(store, 'Orange', { kind: 'person' });
    const o = resolve(store, 'Orange', { kind: 'organization' });
    expect(p.id).not.toBe(o.id);
    expect(pendingMerges(db)).toEqual([]);
  });

  it('similar names by vector when vectors exist', () => {
    const { store, db } = setup();
    const a = resolve(store, 'Kossi Mensah');
    const b = resolve(store, 'Kosi Mensa');
    const c = resolve(store, 'Afi Agbeko');
    expect(pendingMerges(db)).toEqual([]);
    const index = new VectorIndex(db);
    index.ensure({ id: 'test', dim: 3 });
    const doc = (id: string) =>
      (db.raw.prepare("SELECT id FROM memory_docs WHERE kind = 'entity' AND ref_id = ?").get(id) as { id: number }).id;
    index.upsert(doc(a.id), new Float32Array([1, 0, 0]));
    index.upsert(doc(b.id), new Float32Array([0.99, 0.05, 0]));
    index.upsert(doc(c.id), new Float32Array([0, 1, 0]));
    expect(detectMergeCandidates(db, a.id)).toBe(1);
    const [p] = pendingMerges(db);
    expect(p!.reason).toBe('similar');
    expect([p!.a, p!.b].sort()).toEqual([a.id, b.id].sort());
    expect(p!.score).toBeGreaterThanOrEqual(0.92);
  });

  it('rejectMerge removes it from pending and it is not suggested again', () => {
    const { store, db } = setup();
    const jc = resolve(store, 'JC');
    resolve(store, 'Jean-Christophe Dupont');
    const [p] = pendingMerges(db);
    expect(rejectMerge(db, p!.id)).toBe(true);
    expect(rejectMerge(db, p!.id)).toBe(false);
    expect(pendingMerges(db)).toEqual([]);
    expect(detectMergeCandidates(db, jc.id)).toBe(0);
  });
});

describe('mergeEntities', () => {
  it('merge_moves_everything', () => {
    const { store, db } = setup();
    const keep = resolve(store, 'Jean-Christophe Dupont').id;
    const drop = store.insertEntity({ name: 'JC', kind: 'person', aliases: ['Jicé'], localOnly: false, tainted: true, seenAt: NOW });
    const other = resolve(store, 'Awa').id;
    const third = resolve(store, 'Kofi').id;
    const ep1 = episode(store);
    const ep2 = episode(store);
    store.addMentions(ep1, [keep, other], NOW);
    store.addMentions(ep2, [drop, other], NOW);
    store.addMentions(ep2, [drop, third], NOW);
    store.addMentions(ep1, [drop], NOW);
    // Same fact on both: they corroborate after the merge.
    const f1 = store.addFact(fact({ subjectId: keep, episodeId: ep1, confidence: 0.6 })).id;
    const f2 = store.addFact(fact({ subjectId: drop, episodeId: ep2, confidence: 0.6, tainted: true })).id;
    const f3 = store.addFact(
      fact({ subjectId: other, episodeId: ep2, predicate: 'knows', objectValue: null, objectEntityId: drop, statement: 'Knows JC' }),
    ).id;
    const before = store.getEntity(keep)!.mentionCount + store.getEntity(drop)!.mentionCount;

    mergeEntities(db, keep, drop, 'user');

    expect(store.getEntity(drop)).toBeNull();
    const kept = store.getEntity(keep)!;
    expect(kept.mentionCount).toBe(before);
    expect(kept.tainted).toBe(true);
    expect(aliasesOf(db, keep)).toEqual(['jc', 'jice']);
    // Facts: the duplicate is folded into one fact with both sources, the other re-pointed.
    expect(store.getFact(f2)).toBeNull();
    const merged = store.getFact(f1)!;
    expect(merged.confidence).toBeGreaterThan(0.6);
    expect(merged.tainted).toBe(true);
    expect(db.raw.prepare("SELECT tainted FROM memory_docs WHERE kind = 'fact' AND ref_id = ?").get(f1)).toEqual({ tainted: 1 });
    const sources = db.raw.prepare('SELECT episode_id FROM fact_sources WHERE fact_id = ? ORDER BY episode_id').all(f1);
    expect(sources).toHaveLength(2);
    expect(store.getFact(f3)!.objectEntityId).toBe(keep);
    expect(db.raw.prepare("SELECT 1 FROM memory_docs WHERE kind = 'fact' AND ref_id = ?").get(f2)).toBeUndefined();
    // Mentions summed per episode.
    const count = (ep: string) =>
      (db.raw.prepare('SELECT count FROM episode_entities WHERE episode_id = ? AND entity_id = ?').get(ep, keep) as {
        count: number;
      }).count;
    expect(count(ep1)).toBe(2);
    expect(count(ep2)).toBe(2);
    // Edges: keep–other weight 2, keep–third moved, nothing left on drop.
    const weight = (x: string, y: string) =>
      (db.raw.prepare('SELECT weight FROM edges WHERE a_id = ? AND b_id = ?').get(...[x, y].sort()) as
        | { weight: number }
        | undefined)?.weight;
    expect(weight(keep, other)).toBe(2);
    expect(weight(keep, third)).toBe(1);
    for (const t of ['edges', 'entity_aliases', 'episode_entities', 'merge_candidates']) {
      const col = t === 'edges' ? 'a_id = ? OR b_id' : t === 'merge_candidates' ? 'entity_a = ? OR entity_b' : 'entity_id';
      const sql = `SELECT count(*) AS n FROM ${t} WHERE ${col} = ?`;
      const args = col.includes('OR') ? [drop, drop] : [drop];
      expect((db.raw.prepare(sql).get(...args) as { n: number }).n).toBe(0);
    }
    expect(db.raw.prepare("SELECT 1 FROM memory_docs WHERE kind = 'entity' AND ref_id = ?").get(drop)).toBeUndefined();
    const doc = db.raw.prepare("SELECT text, tainted FROM memory_docs WHERE kind = 'entity' AND ref_id = ?").get(keep) as {
      text: string;
      tainted: number;
    };
    expect(doc.text).toContain('JC');
    expect(doc.tainted).toBe(1);
    // Audit.
    const audit = db.raw.prepare("SELECT actor, payload_json FROM audit_log WHERE action = 'memory.merge'").all() as {
      actor: string;
      payload_json: string;
    }[];
    expect(audit).toEqual([{ actor: 'user', payload_json: JSON.stringify({ keepId: keep, dropId: drop }) }]);
    expect(verifyAudit(db).ok).toBe(true);
  });

  it('self_survives_merge', () => {
    const { store, db } = setup();
    store.ensureSelf();
    const moi = store.insertEntity({ name: 'Ifa user', kind: 'person', aliases: [], localOnly: true, tainted: true, seenAt: NOW });
    mergeEntities(db, moi, SELF_ENTITY_ID, 'user');
    expect(store.getEntity(moi)).toBeNull();
    const self = store.getEntity(SELF_ENTITY_ID)!;
    expect(self).not.toBeNull();
    expect([self.tainted, self.localOnly]).toEqual([false, false]);
    const audit = db.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'memory.merge'").get() as {
      payload_json: string;
    };
    expect(JSON.parse(audit.payload_json)).toEqual({ keepId: SELF_ENTITY_ID, dropId: moi });
  });

  it('refuses the same entity or an unknown one, and changes nothing', () => {
    const { store, db } = setup();
    const a = resolve(store, 'Awa').id;
    expect(() => mergeEntities(db, a, a, 'user')).toThrow();
    expect(() => mergeEntities(db, a, 'nope', 'user')).toThrow();
    expect(store.getEntity(a)).not.toBeNull();
    expect(db.raw.prepare('SELECT count(*) AS n FROM audit_log').get()).toEqual({ n: 0 });
  });

  it('rival exclusive facts are settled after the merge', () => {
    const { store, db } = setup();
    const keep = resolve(store, 'Awa Diallo').id;
    const drop = resolve(store, 'Kossi').id;
    const ep = episode(store);
    const works = (subjectId: string, value: string, validFrom: number) =>
      store.addFact(
        fact({ subjectId, episodeId: ep, predicate: 'works_at', objectValue: value, statement: `Works at ${value}`, exclusive: true, validFrom }),
      ).id;
    const older = works(keep, 'Orange', NOW - 2 * DAY);
    const newer = works(drop, 'Sonatel', NOW - DAY);
    mergeEntities(db, keep, drop, 'user');
    expect(store.getFact(older)).toMatchObject({ status: 'superseded', supersededBy: newer, validTo: NOW - DAY });
    expect(store.getFact(newer)).toMatchObject({ status: 'active', subjectId: keep });
  });

  it('a trusted duplicate gives its dates to an untrusted twin', () => {
    const { store, db } = setup();
    const keep = resolve(store, 'Awa Diallo').id;
    const drop = resolve(store, 'Kossi').id;
    const twin = store.addFact(fact({ subjectId: keep, episodeId: episode(store, true), validFrom: NOW - DAY })).id;
    const dup = store.addFact(fact({ subjectId: drop, episodeId: episode(store), validFrom: NOW - 3 * DAY })).id;
    mergeEntities(db, keep, drop, 'user');
    expect(store.getFact(dup)).toBeNull();
    expect(store.getFact(twin)!.validFrom).toBe(NOW - 3 * DAY);
  });

  it('a fact between the two entities is removed', () => {
    const { store, db } = setup();
    const keep = resolve(store, 'Awa Diallo').id;
    const drop = resolve(store, 'Kossi').id;
    const loop = store.addFact(
      fact({ subjectId: keep, episodeId: episode(store), predicate: 'knows', objectValue: null, objectEntityId: drop, statement: 'Knows Kossi' }),
    ).id;
    mergeEntities(db, keep, drop, 'user');
    expect(store.getFact(loop)).toBeNull();
    expect(db.raw.prepare("SELECT 1 FROM memory_docs WHERE kind = 'fact' AND ref_id = ?").get(loop)).toBeUndefined();
  });

  it('rejections of the dropped entity carry over to the kept one', () => {
    const { store, db } = setup();
    const keep = resolve(store, 'Mon collègue').id;
    const drop = resolve(store, 'JC').id;
    const x = resolve(store, 'Jean-Christophe Adjovi').id;
    const [p] = pendingMerges(db);
    expect([p!.a, p!.b].sort()).toEqual([drop, x].sort());
    rejectMerge(db, p!.id);
    mergeEntities(db, keep, drop, 'user');
    const row = db.raw
      .prepare('SELECT status FROM merge_candidates WHERE entity_a = ? AND entity_b = ?')
      .get(...[keep, x].sort()) as { status: string };
    expect(row.status).toBe('rejected');
    expect(pendingMerges(db)).toEqual([]);
  });

  it('suggestions are looked for again on the kept entity', () => {
    const { store, db } = setup();
    const keep = resolve(store, 'Mon collègue').id;
    const drop = resolve(store, 'JC').id;
    const x = resolve(store, 'Jean-Christophe Adjovi').id;
    mergeEntities(db, keep, drop, 'user');
    const pending = pendingMerges(db);
    expect(pending).toHaveLength(1);
    expect([pending[0]!.a, pending[0]!.b].sort()).toEqual([keep, x].sort());
  });

  it('the more specific kind wins over other', () => {
    const { store, db } = setup();
    const keep = resolve(store, 'Le Plateau', { kind: 'other' }).id;
    const drop = resolve(store, 'Plateau de Dakar', { kind: 'place' }).id;
    mergeEntities(db, keep, drop, 'user');
    expect(store.getEntity(keep)!.kind).toBe('place');
  });
});

describe('owner rule: two people are never joined without confirmation', () => {
  it('a shared alias does not join two people whose names disagree', () => {
    const { store, db } = setup();
    const traore = resolve(store, 'Awa Traoré', { aliases: ['Awa'] }).id;
    const diallo = resolve(store, 'Awa Diallo', { aliases: ['Awa'] });
    expect(diallo.created).toBe(true);
    expect(diallo.id).not.toBe(traore);
    const pending = pendingMerges(db);
    expect(pending).toHaveLength(1);
    expect([pending[0]!.a, pending[0]!.b].sort()).toEqual([traore, diallo.id].sort());
  });

  it('an alias match whose names agree resolves and adds the name as an alias', () => {
    const { store, db } = setup();
    const id = resolve(store, 'Jean-Christophe Dupont', { aliases: ['JCD'] }).id;
    expect(resolve(store, 'JC', { aliases: ['JCD'] }).id).toBe(id);
    expect(aliasesOf(db, id)).toEqual(['jc', 'jcd']);
  });

  it('pending suggestions say which side is untrusted', () => {
    const { store, db } = setup();
    resolve(store, 'Jean-Christophe Dupont');
    resolve(store, 'JC', { tainted: true });
    const [p] = pendingMerges(db);
    const tainted = (id: string) => store.getEntity(id)!.tainted;
    expect(p!.aTainted).toBe(tainted(p!.a));
    expect(p!.bTainted).toBe(tainted(p!.b));
    expect([p!.aTainted, p!.bTainted].sort()).toEqual([false, true]);
  });

  it('at most 10 suggestions per entity, best first', () => {
    const { store, db } = setup();
    for (let i = 0; i < 12; i++) resolve(store, `Jean Nom${i}`);
    resolve(store, 'Jean');
    // Each « Jean Nom<i> » ⊇ « Jean »: only 10 of the 12 are kept for « Jean ».
    expect(pendingMerges(db).length).toBe(10);
  });
});

