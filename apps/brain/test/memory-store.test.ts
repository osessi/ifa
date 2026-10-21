import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import { effectiveImportance } from '../src/memory/decay.js';
import { cleanText, normName, normPredicate } from '../src/memory/normalize.js';
import { readMemorySettings } from '../src/memory/settings.js';
import { MemoryStore, SELF_ENTITY_ID, type NewEpisode, type NewFact } from '../src/memory/store.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const DAY = 86_400_000;
const NOW = Date.UTC(2026, 9, 21);

function setup(): { db: Db; store: MemoryStore } {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  return { db, store: new MemoryStore(db, () => NOW) };
}

function episode(store: MemoryStore, over: Partial<NewEpisode> = {}): string {
  return store.createEpisode({
    ts: NOW,
    endedAt: NOW + 1000,
    source: 'conversation',
    title: 'Talk',
    content: 'Content',
    importance: 0.5,
    localOnly: false,
    tainted: false,
    extraction: 'pending',
    ...over,
  });
}

function entity(store: MemoryStore, name: string, localOnly = false, tainted = false): string {
  return store.insertEntity({ name, kind: 'person', aliases: [], localOnly, tainted, seenAt: NOW });
}

function docFlags(db: Db, kind: string, refId: string): { local_only: number; tainted: number } {
  return db.raw.prepare('SELECT local_only, tainted FROM memory_docs WHERE kind = ? AND ref_id = ?').get(kind, refId) as {
    local_only: number;
    tainted: number;
  };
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

function docCount(db: Db, kind: string, refId: string): number {
  return (
    db.raw.prepare('SELECT count(*) AS n FROM memory_docs WHERE kind = ? AND ref_id = ?').get(kind, refId) as {
      n: number;
    }
  ).n;
}

describe('memory normalization', () => {
  it('norm_name_cases', () => {
    expect(normName('Jean-Christophe  DUPONT')).toBe('jean christophe dupont');
    expect(normName('Hôtel‑de‑Ville')).toBe('hotel de ville');
    expect(normPredicate('Travaille chez')).toBe('travaille_chez');
    expect(normPredicate('<script>')).toBe('related_to');
  });

  it('clean_text_strips_format_chars', () => {
    expect(cleanText('a‮b\u0000c', 100)).toBe('abc');
    expect(cleanText(' a \n\t b ', 100)).toBe('a b');
    const cut = cleanText('😀'.repeat(300), 120);
    expect(Array.from(cut)).toHaveLength(120);
    expect(cut).toBe('😀'.repeat(120));
  });
});

describe('memory store', () => {
  it('exclusive_fact_supersedes', () => {
    const { db, store } = setup();
    const ep = episode(store);
    const awa = entity(store, 'Awa');
    const from1 = Date.UTC(2025, 0, 1);
    const from2 = Date.UTC(2026, 2, 1);
    const a = store.addFact(
      fact({ subjectId: awa, episodeId: ep, predicate: 'lives_in', objectValue: 'Cotonou', exclusive: true, validFrom: from1 }),
    );
    const b = store.addFact(
      fact({ subjectId: awa, episodeId: ep, predicate: 'lives_in', objectValue: 'Porto-Novo', exclusive: true, validFrom: from2 }),
    );
    expect(b.outcome).toBe('created');
    expect(b.superseded).toEqual([a.id]);
    const old = store.getFact(a.id)!;
    expect(old.status).toBe('superseded');
    expect(old.validTo).toBe(from2);
    expect(old.supersededBy).toBe(b.id);
    expect(store.getFact(b.id)!.status).toBe('active');
    expect(docCount(db, 'fact', a.id)).toBe(1);
    expect(docCount(db, 'fact', b.id)).toBe(1);
    db.close();
  });

  it('non_exclusive_facts_coexist', () => {
    const { db, store } = setup();
    const ep = episode(store);
    const awa = entity(store, 'Awa');
    const a = store.addFact(fact({ subjectId: awa, episodeId: ep, objectValue: 'tea' }));
    const b = store.addFact(fact({ subjectId: awa, episodeId: ep, objectValue: 'jazz' }));
    expect(b.superseded).toEqual([]);
    expect(store.getFact(a.id)!.status).toBe('active');
    expect(store.getFact(b.id)!.status).toBe('active');
    db.close();
  });

  it('same_fact_corroborates', () => {
    const { db, store } = setup();
    const ep1 = episode(store);
    const ep2 = episode(store);
    const awa = entity(store, 'Awa');
    const a = store.addFact(fact({ subjectId: awa, episodeId: ep1, objectValue: 'Thé vert' }));
    const b = store.addFact(fact({ subjectId: awa, episodeId: ep2, objectValue: 'the  VERT', tainted: true }));
    expect(b).toEqual({ id: a.id, outcome: 'corroborated', superseded: [] });
    const row = store.getFact(a.id)!;
    expect(row.confidence).toBeCloseTo(0.72, 10);
    expect(row.tainted).toBe(true);
    expect((db.raw.prepare('SELECT count(*) AS n FROM facts').get() as { n: number }).n).toBe(1);
    const sources = db.raw.prepare('SELECT episode_id FROM fact_sources WHERE fact_id = ?').all(a.id);
    expect(sources).toHaveLength(2);
    // The same episode again adds no source and does not raise confidence.
    store.addFact(fact({ subjectId: awa, episodeId: ep2, objectValue: 'thé vert' }));
    expect(store.getFact(a.id)!.confidence).toBeCloseTo(0.72, 10);
    db.close();
  });

  it('entity_flags_are_sticky', () => {
    const { db, store } = setup();
    const a = entity(store, 'Awa', true);
    store.noteSeen(a, NOW + 1, { localOnly: false, tainted: false });
    expect(store.getEntity(a)!).toMatchObject({ localOnly: true, tainted: false, lastSeenAt: NOW + 1 });
    expect(docFlags(db, 'entity', a)).toEqual({ local_only: 1, tainted: 0 });
    const b = entity(store, 'Kofi');
    store.noteSeen(b, NOW + 1, { localOnly: false, tainted: true });
    expect(store.getEntity(b)!).toMatchObject({ localOnly: false, tainted: true });
    expect(docFlags(db, 'entity', b)).toEqual({ local_only: 0, tainted: 1 });
    db.close();
  });

  it('alias_flags_or_into_entity', () => {
    const { db, store } = setup();
    const a = entity(store, 'Awa');
    expect(docFlags(db, 'entity', a)).toEqual({ local_only: 0, tainted: 0 });
    store.addAliases(a, ['Awa D.'], { localOnly: true, tainted: true });
    expect(store.getEntity(a)!).toMatchObject({ localOnly: true, tainted: true });
    expect(docFlags(db, 'entity', a)).toEqual({ local_only: 1, tainted: 1 });
    expect(docFlags(db, 'entity', entity(store, 'Kofi', false, true))).toEqual({ local_only: 0, tainted: 1 });
    db.close();
  });

  it('tainted_fact_never_supersedes_trusted', () => {
    const { db, store } = setup();
    const ep = episode(store);
    const awa = entity(store, 'Awa');
    const base = { subjectId: awa, episodeId: ep, predicate: 'lives_in', exclusive: true };
    const trusted = store.addFact(fact({ ...base, objectValue: 'Cotonou', validFrom: Date.UTC(2025, 0, 1) }));
    const untrusted = store.addFact(
      fact({ ...base, objectValue: 'Lomé', validFrom: Date.UTC(2026, 0, 1), tainted: true }),
    );
    expect(untrusted.superseded).toEqual([]);
    expect(store.getFact(trusted.id)!).toMatchObject({ status: 'active', validTo: null });
    expect(store.getFact(untrusted.id)!).toMatchObject({ status: 'active', tainted: true });
    // A trusted fact still closes both.
    const next = store.addFact(fact({ ...base, objectValue: 'Porto-Novo', validFrom: Date.UTC(2026, 5, 1) }));
    expect(next.superseded.sort()).toEqual([trusted.id, untrusted.id].sort());
    db.close();
  });

  it('trust_comes_from_provenance', () => {
    const { db, store } = setup();
    const clean = episode(store);
    const dirty = episode(store, { tainted: true });
    const awa = entity(store, 'Awa');
    const base = { subjectId: awa, predicate: 'lives_in', exclusive: true };
    const trusted = store.addFact(fact({ ...base, episodeId: clean, objectValue: 'Cotonou' }));
    // An untrusted corroboration sets the sticky taint bit but not the trust.
    store.addFact(fact({ ...base, episodeId: dirty, objectValue: 'Cotonou', tainted: true }));
    expect(store.getFact(trusted.id)!.tainted).toBe(true);
    const attack = store.addFact(fact({ ...base, episodeId: dirty, objectValue: 'Lomé', tainted: true }));
    expect(attack.superseded).toEqual([]);
    expect(store.getFact(trusted.id)!.status).toBe('active');
    // A fact with only untrusted sources can be superseded by another untrusted one.
    const next = store.addFact(fact({ ...base, episodeId: dirty, objectValue: 'Kara', tainted: true }));
    expect(next.superseded).toEqual([attack.id]);
    db.close();
  });

  it('out_of_order_fact_is_historical', () => {
    const { db, store } = setup();
    const ep = episode(store);
    const awa = entity(store, 'Awa');
    const base = { subjectId: awa, episodeId: ep, predicate: 'works_at', exclusive: true };
    const later = Date.UTC(2026, 2, 1);
    const current = store.addFact(fact({ ...base, objectValue: 'Sonatel', validFrom: later }));
    const old = store.addFact(fact({ ...base, objectValue: 'Orange', validFrom: Date.UTC(2025, 0, 1) }));
    expect(old.superseded).toEqual([]);
    expect(store.getFact(current.id)!).toMatchObject({ status: 'active', validTo: null });
    expect(store.getFact(old.id)!).toMatchObject({
      status: 'superseded',
      validFrom: Date.UTC(2025, 0, 1),
      validTo: later,
      supersededBy: current.id,
    });
    // A given end before the successor's start is kept.
    const older = store.addFact(
      fact({ ...base, objectValue: 'Moov', validFrom: Date.UTC(2023, 0, 1), validTo: Date.UTC(2024, 0, 1) }),
    );
    expect(store.getFact(older.id)!).toMatchObject({ status: 'superseded', validTo: Date.UTC(2024, 0, 1) });
    db.close();
  });

  it('null_date_uses_source_episode_ts', () => {
    const { db, store } = setup();
    const recent = episode(store);
    const past = episode(store, { ts: Date.UTC(2025, 5, 1) });
    const awa = entity(store, 'Awa');
    const base = { subjectId: awa, predicate: 'lives_in', exclusive: true };
    const current = store.addFact(fact({ ...base, episodeId: recent, objectValue: 'Cotonou', validFrom: Date.UTC(2026, 2, 1) }));
    const old = store.addFact(fact({ ...base, episodeId: past, objectValue: 'Lomé' }));
    expect(store.getFact(current.id)!.status).toBe('active');
    expect(store.getFact(old.id)!).toMatchObject({
      status: 'superseded',
      validFrom: null,
      validTo: Date.UTC(2026, 2, 1),
      supersededBy: current.id,
    });
    db.close();
  });

  it('ended_fact_never_supersedes', () => {
    const { db, store } = setup();
    const ep = episode(store);
    const awa = entity(store, 'Awa');
    const base = { subjectId: awa, episodeId: ep, predicate: 'lives_in', exclusive: true };
    const current = store.addFact(fact({ ...base, objectValue: 'Cotonou', validFrom: Date.UTC(2020, 0, 1) }));
    const ended = store.addFact(
      fact({ ...base, objectValue: 'Lomé', validFrom: Date.UTC(2024, 0, 1), validTo: Date.UTC(2025, 0, 1) }),
    );
    expect(ended.superseded).toEqual([]);
    expect(store.getFact(current.id)!.status).toBe('active');
    expect(store.getFact(ended.id)!).toMatchObject({ status: 'superseded', supersededBy: null, validTo: Date.UTC(2025, 0, 1) });
    db.close();
  });

  it('fact_taint_comes_from_source_episode', () => {
    const { db, store } = setup();
    const dirty = episode(store, { tainted: true, localOnly: true });
    const awa = entity(store, 'Awa');
    const a = store.addFact(fact({ subjectId: awa, episodeId: dirty }));
    expect(store.getFact(a.id)!).toMatchObject({ tainted: true, localOnly: true });
    expect(docFlags(db, 'fact', a.id)).toEqual({ local_only: 1, tainted: 1 });
    expect(() => store.addFact(fact({ subjectId: awa, episodeId: dirty, objectValue: 'x', level: 'procedural' }))).toThrow();
    db.close();
  });

  it('forgotten_source_gives_no_trust', () => {
    const { db, store } = setup();
    const clean = episode(store);
    const dirty = episode(store, { tainted: true });
    const awa = entity(store, 'Awa');
    const base = { subjectId: awa, predicate: 'lives_in', exclusive: true };
    const trusted = store.addFact(fact({ ...base, episodeId: clean, objectValue: 'Cotonou' }));
    db.raw.prepare('UPDATE episodes SET forget_at = ? WHERE id = ?').run(NOW, clean);
    const next = store.addFact(fact({ ...base, episodeId: dirty, objectValue: 'Lomé', tainted: true }));
    expect(next.superseded).toEqual([trusted.id]);
    db.close();
  });

  it('clean_corroboration_settles_conflict', () => {
    const { db, store } = setup();
    const clean = episode(store);
    const clean2 = episode(store);
    const dirty = episode(store, { tainted: true });
    const awa = entity(store, 'Awa');
    const base = { subjectId: awa, predicate: 'lives_in', exclusive: true };
    const a = store.addFact(fact({ ...base, episodeId: clean, objectValue: 'Cotonou', validFrom: Date.UTC(2025, 0, 1) }));
    const b = store.addFact(fact({ ...base, episodeId: dirty, objectValue: 'Lomé', validFrom: Date.UTC(2026, 0, 1) }));
    expect(store.getFact(a.id)!.status).toBe('active');
    // A clean episode confirms Lomé: both are trusted now, the later start wins.
    const c = store.addFact(fact({ ...base, episodeId: clean2, objectValue: 'Lomé' }));
    expect(c).toEqual({ id: b.id, outcome: 'corroborated', superseded: [a.id] });
    // The start comes from the clean evidence (its episode time), not from the tainted one.
    expect(store.getFact(b.id)!.validFrom).toBe(NOW);
    expect(store.getFact(a.id)!).toMatchObject({ status: 'superseded', validTo: NOW, supersededBy: b.id });
    expect(store.getFact(b.id)!.status).toBe('active');
    db.close();
  });

  it('trusted_fact_closes_future_dated_tainted_rival', () => {
    const { db, store } = setup();
    const clean = episode(store);
    const dirty = episode(store, { tainted: true });
    const awa = entity(store, 'Awa');
    const base = { subjectId: awa, predicate: 'lives_in', exclusive: true };
    const bad = store.addFact(fact({ ...base, episodeId: dirty, objectValue: 'Lomé', validFrom: Date.UTC(2099, 0, 1) }));
    // No future dates from untrusted content: capped at the source episode time.
    expect(store.getFact(bad.id)!.validFrom).toBe(NOW);
    const good = store.addFact(fact({ ...base, episodeId: clean, objectValue: 'Cotonou', validFrom: Date.UTC(2026, 2, 1) }));
    expect(good.superseded).toEqual([bad.id]);
    expect(store.getFact(good.id)!.status).toBe('active');
    // Closed regardless of dates, and its interval is not inverted.
    expect(store.getFact(bad.id)!).toMatchObject({ status: 'superseded', supersededBy: good.id, validTo: NOW });
    db.close();
  });

  it('clean_corroboration_rederives_start', () => {
    const { db, store } = setup();
    const clean = episode(store);
    const dirty = episode(store, { tainted: true });
    const confirm = episode(store, { ts: Date.UTC(2026, 0, 1) });
    const awa = entity(store, 'Awa');
    const base = { subjectId: awa, predicate: 'lives_in', exclusive: true };
    const current = store.addFact(fact({ ...base, episodeId: clean, objectValue: 'Cotonou', validFrom: Date.UTC(2026, 5, 1) }));
    const bad = store.addFact(fact({ ...base, episodeId: dirty, objectValue: 'Lomé', validFrom: Date.UTC(2099, 0, 1) }));
    expect(store.getFact(current.id)!.status).toBe('active');
    store.addFact(fact({ ...base, episodeId: confirm, objectValue: 'Lomé' }));
    // Re-derived from the clean episode (2026-01-01): older than Cotonou, so it becomes history.
    expect(store.getFact(bad.id)!).toMatchObject({
      validFrom: Date.UTC(2026, 0, 1),
      status: 'superseded',
      supersededBy: current.id,
      validTo: Date.UTC(2026, 5, 1),
    });
    expect(store.getFact(current.id)!.status).toBe('active');
    db.close();
  });

  it('tainted_corroboration_does_not_date_trusted_fact', () => {
    const { db, store } = setup();
    const clean = episode(store);
    const dirty = episode(store, { tainted: true });
    const awa = entity(store, 'Awa');
    const a = store.addFact(fact({ subjectId: awa, episodeId: clean }));
    store.addFact(fact({ subjectId: awa, episodeId: dirty, validFrom: Date.UTC(2020, 0, 1) }));
    expect(store.getFact(a.id)!.validFrom).toBeNull();
    db.close();
  });

  it('inverted_interval_refused', () => {
    const { db, store } = setup();
    const ep = episode(store);
    const awa = entity(store, 'Awa');
    expect(() =>
      store.addFact(fact({ subjectId: awa, episodeId: ep, validFrom: Date.UTC(2026, 1, 1), validTo: Date.UTC(2026, 0, 1) })),
    ).toThrow();
    db.close();
  });

  it('fact_input_cleaned_and_date_filled', () => {
    const { db, store } = setup();
    const ep1 = episode(store);
    const ep2 = episode(store);
    const awa = entity(store, 'Awa');
    const a = store.addFact(
      fact({ subjectId: awa, episodeId: ep1, predicate: 'Travaille chez', objectValue: `So\u202Enatel${'x'.repeat(400)}`, statement: `s\u0000${'y'.repeat(400)}` }),
    );
    const row = store.getFact(a.id)!;
    expect(row.predicate).toBe('travaille_chez');
    expect(Array.from(row.statement)).toHaveLength(300);
    expect(row.statement.startsWith('sy')).toBe(true);
    expect(row.objectValue!.startsWith('Sonatel')).toBe(true);
    expect(row.validFrom).toBeNull();
    store.addFact(
      fact({ subjectId: awa, episodeId: ep2, predicate: 'travaille_chez', objectValue: row.objectValue, validFrom: Date.UTC(2026, 2, 1) }),
    );
    expect(store.getFact(a.id)!.validFrom).toBe(Date.UTC(2026, 2, 1));
    db.close();
  });

  it('co_mentions_build_edges', () => {
    const { db, store } = setup();
    const ep = episode(store);
    const ids = ['Awa', 'Kofi', 'Jean-Christophe Dupont'].map((n) => entity(store, n));
    const edges = () =>
      db.raw.prepare('SELECT a_id, b_id, weight FROM edges').all() as { a_id: string; b_id: string; weight: number }[];
    store.addMentions(ep, ids, NOW);
    expect(edges()).toHaveLength(3);
    for (const e of edges()) {
      expect(e.weight).toBe(1);
      expect(e.a_id < e.b_id).toBe(true);
    }
    store.addMentions(ep, ids, NOW + 5);
    for (const e of edges()) expect(e.weight).toBe(2);
    expect(store.getEntity(ids[0]!)!.mentionCount).toBe(2);
    const link = db.raw.prepare('SELECT count FROM episode_entities WHERE entity_id = ?').get(ids[0]) as {
      count: number;
    };
    expect(link.count).toBe(2);
    db.close();
  });

  it('find_entity_by_name_or_alias', () => {
    const { db, store } = setup();
    const id = store.insertEntity({
      name: 'Jean-Christophe Dupont',
      kind: 'person',
      aliases: ['JC'],
      localOnly: false,
      tainted: false,
      seenAt: NOW,
    });
    expect(store.findEntity('jean christophe dupont', 'person')).toBe(id);
    expect(store.findEntity('jc', 'person')).toBe(id);
    expect(store.findEntity('jc', 'organization')).toBeNull();
    store.addAliases(id, ['Jean-Christophe'], { localOnly: false, tainted: false });
    expect(store.findEntity('jean christophe', 'person')).toBe(id);
    db.close();
  });

  it('episode_cleaned_and_indexed', () => {
    const { db, store } = setup();
    const id = episode(store, { title: `x‮${'y'.repeat(200)}`, messageRange: { first: 3, last: 7 } });
    const row = store.getEpisode(id)!;
    expect(row.title).toBe(`x${'y'.repeat(119)}`);
    expect(row.firstMessageId).toBe(3);
    const doc = db.raw.prepare("SELECT text FROM memory_docs WHERE kind = 'episode' AND ref_id = ?").get(id) as {
      text: string;
    };
    expect(doc.text).toBe(`${row.title}\nContent`);
    store.setExtraction(id, 'pending', { retryAt: NOW + 120_000 });
    store.setExtraction(id, 'failed');
    const after = store.getEpisode(id)!;
    expect(after.extraction).toBe('failed');
    expect(after.extractionAttempts).toBe(2);
    expect(after.nextAttemptAt).toBeNull();
    store.touch([{ kind: 'episode', id }], NOW + 9);
    expect(store.getEpisode(id)!.accessCount).toBe(1);
    expect(store.getEpisode(id)!.lastAccessAt).toBe(NOW + 9);
    expect(store.removeDocs([{ kind: 'episode', refId: id }])).toHaveLength(1);
    expect(docCount(db, 'episode', id)).toBe(0);
    db.close();
  });

  it('ensure_self', () => {
    const { db, store } = setup();
    expect(store.ensureSelf()).toBe(SELF_ENTITY_ID);
    expect(store.getEntity(SELF_ENTITY_ID)!.name).toBe('Moi');
    expect(store.ensureSelf()).toBe(SELF_ENTITY_ID);
    store.noteSeen(SELF_ENTITY_ID, NOW + 1, { localOnly: true, tainted: true });
    store.addAliases(SELF_ENTITY_ID, ['me'], { localOnly: true, tainted: true });
    expect(store.getEntity(SELF_ENTITY_ID)!).toMatchObject({ localOnly: false, tainted: false });
    expect(docFlags(db, 'entity', SELF_ENTITY_ID)).toEqual({ local_only: 0, tainted: 0 });
    db.close();
  });
});

describe('memory decay and settings', () => {
  it('decay_half_life', () => {
    expect(effectiveImportance({ kind: 'fact', importance: 0.8, pinned: false, at: NOW - 180 * DAY }, NOW)).toBeCloseTo(0.4);
    expect(effectiveImportance({ kind: 'fact', importance: 0.8, pinned: true, at: NOW - 180 * DAY }, NOW)).toBe(1);
    expect(effectiveImportance({ kind: 'episode', importance: 0.6, pinned: false, at: NOW - 30 * DAY }, NOW)).toBeCloseTo(0.3);
    expect(effectiveImportance({ kind: 'episode', importance: 0.6, pinned: false, at: NOW + DAY }, NOW)).toBe(0.6);
  });

  it('settings_fallback', () => {
    const values: Record<string, unknown> = { 'memory.summary.daily_at': '25:00', 'memory.auto_recall.max_items': 9 };
    const reader = { get: (k: string) => values[k] ?? null };
    const s = readMemorySettings(reader);
    expect(s.dailyAt).toBe('21:30');
    expect(s.compactAfterDays).toBeNull();
    expect(s.autoRecallMaxItems).toBe(5);
    expect(s.activityEnabled).toBe(true);
    values['memory.decay.compact_after_days'] = 10;
    expect(readMemorySettings(reader).compactAfterDays).toBeNull();
    values['memory.decay.compact_after_days'] = 60;
    values['memory.summary.daily_at'] = '07:05';
    values['memory.extraction_mode'] = 'local';
    expect(readMemorySettings(reader)).toMatchObject({ compactAfterDays: 60, dailyAt: '07:05', extractionMode: 'local' });
  });
});
