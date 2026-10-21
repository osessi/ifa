import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { WrongKeyError, openDatabase, type Db } from '../src/db/open.js';
import { KEY_A, KEY_B, useTempDir } from './helpers.js';

const tmp = useTempDir();

const MEMORY_TABLES = [
  'episodes',
  'entities',
  'entity_aliases',
  'facts',
  'fact_sources',
  'episode_entities',
  'edges',
  'summaries',
  'summary_episodes',
  'merge_candidates',
  'activity',
  'memory_docs',
  'memory_fts',
];

function insertDoc(db: Db, refId: string, text: string): number {
  const r = db.raw
    .prepare("INSERT INTO memory_docs (kind, ref_id, text, ts) VALUES ('episode', ?, ?, 1)")
    .run(refId, text);
  return Number(r.lastInsertRowid);
}

function ftsIds(db: Db, query: string): number[] {
  return (db.raw.prepare('SELECT rowid FROM memory_fts WHERE memory_fts MATCH ?').all(query) as { rowid: number }[]).map(
    (r) => r.rowid,
  );
}

function insertEpisode(db: Db, id: string): void {
  db.raw
    .prepare(
      `INSERT INTO episodes (id, ts, ended_at, source, title, content, importance, created_at)
       VALUES (?, 1, 2, 'chat', 't', 'c', 0.5, 1)`,
    )
    .run(id);
}

describe('memory database', () => {
  it('memory_tables_exist', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    const names = (db.raw.prepare('SELECT name FROM sqlite_master').all() as { name: string }[]).map((r) => r.name);
    for (const t of MEMORY_TABLES) expect(names).toContain(t);
    db.close();
  });

  it('fts_follows_docs', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    const id = insertDoc(db, 'e1', 'Réunion avec Jean-Christophe à Cotonou');
    expect(ftsIds(db, 'reunion')).toEqual([id]);
    expect(ftsIds(db, 'cotonou')).toEqual([id]);
    db.raw.prepare('UPDATE memory_docs SET text = ? WHERE id = ?').run('Déjeuner avec Awa', id);
    expect(ftsIds(db, 'reunion')).toEqual([]);
    expect(ftsIds(db, 'dejeuner')).toEqual([id]);
    db.raw.prepare('DELETE FROM memory_docs WHERE id = ?').run(id);
    expect(ftsIds(db, 'dejeuner')).toEqual([]);
    db.close();
  });

  it('fts_secure_delete_removes_term', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    insertDoc(db, 'keep', 'Déjeuner avec Awa');
    const id = insertDoc(db, 'gone', 'Le code est zorglubquartz');
    const needle = Buffer.from('zorglubquartz');
    const blobs = () => (db.raw.prepare('SELECT block FROM memory_fts_data').all() as { block: Buffer | null }[]).map((r) => r.block);
    // sanity: the term is in the shadow table before deletion
    expect(blobs().some((b) => b !== null && b.includes(needle))).toBe(true);
    db.raw.prepare('DELETE FROM memory_docs WHERE id = ?').run(id);
    expect(blobs().some((b) => b !== null && b.includes(needle))).toBe(false);
    db.close();
  });

  it('pragmas_on', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    expect(db.raw.pragma('secure_delete', { simple: true })).toBe(1);
    expect(db.raw.pragma('foreign_keys', { simple: true })).toBe(1);
    db.close();
  });

  it('fact_sources_cascade', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    insertEpisode(db, 'ep1');
    db.raw
      .prepare(
        `INSERT INTO entities (id, kind, name, name_norm, importance, first_seen_at, last_seen_at, mention_count, created_at, updated_at)
         VALUES ('jc', 'person', 'Jean-Christophe Dupont', 'jean christophe dupont', 0.5, 1, 1, 1, 1, 1)`,
      )
      .run();
    db.raw
      .prepare(
        `INSERT INTO facts (id, subject_id, predicate, object_value, statement, level, exclusive, recorded_at, status,
           confidence, importance, extractor)
         VALUES ('f1', 'jc', 'lives_in', 'Cotonou', 'Jean-Christophe lives in Cotonou', 'semantic', 1, 1, 'active', 0.6, 0.5, 'test')`,
      )
      .run();
    db.raw.prepare("INSERT INTO fact_sources (fact_id, episode_id) VALUES ('f1', 'ep1')").run();
    db.raw.prepare("DELETE FROM episodes WHERE id = 'ep1'").run();
    expect(db.raw.prepare('SELECT count(*) AS n FROM fact_sources').get()).toEqual({ n: 0 });
    expect(db.raw.prepare("SELECT id FROM facts WHERE id = 'f1'").get()).toEqual({ id: 'f1' });
    db.close();
  });

  it('foreign_keys_enforced', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    expect(() =>
      db.raw.prepare("INSERT INTO fact_sources (fact_id, episode_id) VALUES ('nope', 'nope')").run(),
    ).toThrow(/FOREIGN KEY/);
    db.close();
  });

  it('reopen_keeps_memory', () => {
    const path = join(tmp(), 'ifa.db');
    const db = openDatabase(path, KEY_A);
    insertEpisode(db, 'ep1');
    const id = insertDoc(db, 'ep1', 'Réunion avec Jean-Christophe à Cotonou');
    db.close();
    const again = openDatabase(path, KEY_A);
    expect(again.raw.prepare("SELECT id FROM episodes WHERE id = 'ep1'").get()).toEqual({ id: 'ep1' });
    expect(ftsIds(again, 'reunion')).toEqual([id]);
    again.close();
    expect(() => openDatabase(path, KEY_B)).toThrow(WrongKeyError);
  });
});
