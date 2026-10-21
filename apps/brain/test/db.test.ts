import { closeSync, openSync, readFileSync, readSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { totalmem } from 'node:os';
import { WrongKeyError, openDatabase, pageCacheKib, sizePageCache } from '../src/db/open.js';
import { KEY_A, KEY_B, useTempDir } from './helpers.js';

const tmp = useTempDir();

describe('openDatabase', () => {
  it('encrypted_file_is_not_plain_sqlite', () => {
    const path = join(tmp(), 'ifa.db');
    const db = openDatabase(path, KEY_A);
    db.raw.prepare('INSERT INTO settings(key, value_json, updated_at) VALUES (?, ?, ?)').run('k', '1', 1);
    db.close();
    const head = Buffer.alloc(16);
    const fd = openSync(path, 'r');
    readSync(fd, head, 0, 16, 0);
    closeSync(fd);
    expect(head.toString('latin1')).not.toBe('SQLite format 3\0');
  });

  it('wrong_key_throws', () => {
    const path = join(tmp(), 'ifa.db');
    openDatabase(path, KEY_A).close();
    const before = readFileSync(path);
    const sizeBefore = statSync(path).size;
    expect(() => openDatabase(path, KEY_B)).toThrow(WrongKeyError);
    expect(statSync(path).size).toBe(sizeBefore);
    expect(readFileSync(path).equals(before)).toBe(true);
    // the right key still opens it afterwards
    openDatabase(path, KEY_A).close();
  });

  it('messages_carry_taint_flags', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    const cols = (t: string) =>
      (db.raw.prepare(`PRAGMA table_info(${t})`).all() as { name: string; notnull: number; dflt_value: string | null }[]).map(
        (c) => [c.name, c.notnull, c.dflt_value],
      );
    expect(cols('conversations')).toEqual([
      ['id', 1, null],
      ['started_at', 1, null],
      ['last_at', 1, null],
      ['trigger', 1, null],
    ]);
    expect(cols('messages')).toEqual([
      ['id', 1, null],
      ['conversation_id', 1, null],
      ['ts', 1, null],
      ['role', 1, null],
      ['content_json', 1, null],
      ['tainted', 1, 'false'],
      ['local_only', 1, 'false'],
      ['speech_unsafe', 1, 'false'],
    ]);
    db.raw.prepare('INSERT INTO conversations VALUES (?, ?, ?, ?)').run('c1', 1, 1, 'text');
    db.raw.prepare('INSERT INTO messages (conversation_id, ts, role, content_json) VALUES (?, ?, ?, ?)').run('c1', 1, 'user', '"a"');
    expect(db.raw.prepare('SELECT tainted, local_only, speech_unsafe FROM messages').get()).toEqual({
      tainted: 0,
      local_only: 0,
      speech_unsafe: 0,
    });
    db.close();
  });

  it('vec_extension_loaded', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    const row = db.raw.prepare('SELECT vec_version() AS v').get() as { v: unknown };
    expect(typeof row.v).toBe('string');
    db.close();
  });

  it('new_file_is_incremental_and_an_old_one_is_left_for_the_worker', () => {
    const path = join(tmp(), 'av.db');
    const db = openDatabase(path, KEY_A);
    expect(db.raw.pragma('auto_vacuum', { simple: true })).toBe(2);
    db.raw.pragma('auto_vacuum = NONE');
    db.raw.exec('VACUUM');
    db.close();
    const old = openDatabase(path, KEY_A);
    expect(old.raw.pragma('auto_vacuum', { simple: true })).toBe(0);
    old.close();
  });

  it('creates_missing_parent_directory', () => {
    const path = join(tmp(), 'nested', 'dir', 'ifa.db');
    openDatabase(path, KEY_A).close();
    expect(statSync(path).size).toBeGreaterThan(0);
  });
});

describe('page cache', () => {
  const GB = 1024 ** 3;

  it('page_cache_follows_the_vectors_within_bounds', () => {
    expect(pageCacheKib(0, 32 * GB)).toBe(16 * 1024);
    expect(pageCacheKib(20_000, 32 * GB)).toBe(4 * 20_000 + 16 * 1024);
    expect(pageCacheKib(1_000_000, 32 * GB)).toBe(256 * 1024);
    expect(pageCacheKib(20_000, GB / 2)).toBe(Math.floor(GB / 2 / 1024 / 10));
  });

  it('open_and_indexing_size_the_page_cache', () => {
    const db = openDatabase(join(tmp(), 'cache.db'), KEY_A);
    expect(db.raw.pragma('cache_size', { simple: true })).toBe(-pageCacheKib(0, totalmem()));
    const add = db.raw.prepare("INSERT INTO memory_docs (kind, ref_id, text, ts, local_only, tainted, embed_state) VALUES ('episode', ?, 'x', 0, 0, 0, 'done')");
    db.raw.transaction(() => {
      for (let i = 0; i < 1000; i++) add.run(`e${i}`);
    })();
    expect(sizePageCache(db.raw, 32 * GB)).toBe(4 * 1000 + 16 * 1024);
    expect(db.raw.pragma('cache_size', { simple: true })).toBe(-(4 * 1000 + 16 * 1024));
    db.close();
  });
});
