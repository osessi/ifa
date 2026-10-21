import { cpSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import Database from 'better-sqlite3';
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

const EPISODE_COLS =
  'id, ts, ended_at, source, conversation_id, turn_id, first_message_id, last_message_id, title, content, importance, pinned, ' +
  'local_only, tainted, extraction, extraction_attempts, next_attempt_at, forget_at, compacted_at, access_count, last_access_at, created_at';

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

function insertEntity(db: Db, id: string): void {
  db.raw
    .prepare(
      `INSERT INTO entities (id, kind, name, name_norm, importance, first_seen_at, last_seen_at, mention_count, created_at, updated_at)
       VALUES (?, 'person', ?, ?, 0.5, 1, 1, 1, 1, 1)`,
    )
    .run(id, id, id);
}

/** Episode ep1, entity jc, fact f1 sourced by ep1. */
function seedFactSource(db: Db): void {
  insertEpisode(db, 'ep1');
  insertEntity(db, 'jc');
  db.raw
    .prepare(
      `INSERT INTO facts (id, subject_id, predicate, object_value, statement, level, exclusive, recorded_at, status,
         confidence, importance, extractor)
       VALUES ('f1', 'jc', 'lives_in', 'Cotonou', 'Jean-Christophe lives in Cotonou', 'semantic', 1, 1, 'active', 0.6, 0.5, 'test')`,
    )
    .run();
  db.raw.prepare("INSERT INTO fact_sources (fact_id, episode_id) VALUES ('f1', 'ep1')").run();
}

/** Copies the real migrations into `dir` and appends one migration made of `statements`. */
function withExtraMigration(dir: string, statements: string[]): string {
  const folder = join(dir, 'drizzle');
  cpSync(fileURLToPath(new URL('../drizzle', import.meta.url)), folder, { recursive: true });
  const journalPath = join(folder, 'meta', '_journal.json');
  const journal = JSON.parse(readFileSync(journalPath, 'utf8')) as {
    entries: { idx: number; version: string; when: number; tag: string; breakpoints: boolean }[];
  };
  const last = journal.entries.at(-1)!;
  const tag = `${String(last.idx + 1).padStart(4, '0')}_test`;
  journal.entries.push({ ...last, idx: last.idx + 1, when: last.when + 1, tag });
  writeFileSync(journalPath, JSON.stringify(journal));
  writeFileSync(join(folder, `${tag}.sql`), statements.join('\n--> statement-breakpoint\n'));
  return folder;
}

/** The `CREATE TABLE episodes` statement from the real 0004 migration. */
function episodesDdl(): string {
  const sql = readFileSync(fileURLToPath(new URL('../drizzle/0004_memory.sql', import.meta.url)), 'utf8');
  return sql.split('--> statement-breakpoint').find((st) => st.includes('CREATE TABLE `episodes`'))!.trim();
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
    // Prove the pragmas can be off on this build, so the check below is not a library default.
    const plain = new Database(':memory:');
    plain.pragma('foreign_keys = OFF');
    plain.pragma('secure_delete = OFF');
    expect(plain.pragma('foreign_keys', { simple: true })).toBe(0);
    expect(plain.pragma('secure_delete', { simple: true })).toBe(0);
    plain.close();
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    expect(db.raw.pragma('secure_delete', { simple: true })).toBe(1);
    expect(db.raw.pragma('foreign_keys', { simple: true })).toBe(1);
    db.close();
  });

  it('table_rebuild_migration_keeps_cascaded_rows', () => {
    const dir = tmp();
    const path = join(dir, 'ifa.db');
    const db = openDatabase(path, KEY_A);
    seedFactSource(db);
    db.close();
    // Same statement sequence drizzle-kit generates to rebuild a table; the migrator wraps it in BEGIN ... COMMIT,
    // where its PRAGMA foreign_keys=OFF is a no-op, so only openDatabase can keep DROP TABLE from cascading.
    const folder = withExtraMigration(dir, [
      'PRAGMA foreign_keys=OFF;',
      episodesDdl().replace('CREATE TABLE `episodes`', 'CREATE TABLE `__new_episodes`'),
      `INSERT INTO \`__new_episodes\`(${EPISODE_COLS}) SELECT ${EPISODE_COLS} FROM \`episodes\`;`,
      'DROP TABLE `episodes`;',
      'ALTER TABLE `__new_episodes` RENAME TO `episodes`;',
      'PRAGMA foreign_keys=ON;',
    ]);
    const again = openDatabase(path, KEY_A, folder);
    expect(again.raw.prepare('SELECT fact_id, episode_id FROM fact_sources').all()).toEqual([{ fact_id: 'f1', episode_id: 'ep1' }]);
    expect(again.raw.pragma('foreign_keys', { simple: true })).toBe(1);
    again.close();
  });

  it('migration_leaving_dangling_rows_throws', () => {
    const dir = tmp();
    const path = join(dir, 'ifa.db');
    openDatabase(path, KEY_A).close();
    const folder = withExtraMigration(dir, ["INSERT INTO `fact_sources` (`fact_id`, `episode_id`) VALUES ('nope', 'nope');"]);
    expect(() => openDatabase(path, KEY_A, folder)).toThrow(/foreign key/i);
  });

  it('fact_sources_cascade', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    seedFactSource(db);
    db.raw.prepare("DELETE FROM episodes WHERE id = 'ep1'").run();
    expect(db.raw.prepare('SELECT count(*) AS n FROM fact_sources').get()).toEqual({ n: 0 });
    expect(db.raw.prepare("SELECT id FROM facts WHERE id = 'f1'").get()).toEqual({ id: 'f1' });
    db.close();
  });

  it('foreign_keys_enforced', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    expect(() => db.raw.prepare("INSERT INTO fact_sources (fact_id, episode_id) VALUES ('nope', 'nope')").run()).toThrow(
      /FOREIGN KEY/,
    );
    db.close();
  });

  it('pair_order_checks', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    insertEntity(db, 'aa');
    insertEntity(db, 'jc');
    const run = (sql: string) => () => db.raw.prepare(sql).run();
    expect(run("INSERT INTO edges (a_id, b_id, weight, first_at, last_at) VALUES ('jc', 'aa', 1, 1, 1)")).toThrow(/CHECK/);
    expect(run("INSERT INTO merge_candidates (entity_a, entity_b, score, reason, created_at) VALUES ('jc', 'aa', 0.9, 'r', 1)")).toThrow(
      /CHECK/,
    );
    run("INSERT INTO merge_candidates (entity_a, entity_b, score, reason, created_at) VALUES ('aa', 'jc', 0.9, 'r', 1)")();
    db.close();
  });

  it('summaries_keyed_by_day_text', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    const cols = db.raw.prepare('PRAGMA table_info(summaries)').all() as { name: string; type: string }[];
    expect(cols.find((c) => c.name === 'period_start')?.type).toBe('TEXT');
    const ins = db.raw.prepare(
      `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, created_at)
       VALUES (?, 'day', '2026-10-21', 1, 'c', '{}', 1)`,
    );
    ins.run('s1');
    expect(() => ins.run('s2')).toThrow(/UNIQUE/);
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
