import { closeSync, openSync, readFileSync, readSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { WrongKeyError, openDatabase } from '../src/db/open.js';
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

  it('vec_extension_loaded', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    const row = db.raw.prepare('SELECT vec_version() AS v').get() as { v: unknown };
    expect(typeof row.v).toBe('string');
    db.close();
  });

  it('creates_missing_parent_directory', () => {
    const path = join(tmp(), 'nested', 'dir', 'ifa.db');
    openDatabase(path, KEY_A).close();
    expect(statSync(path).size).toBeGreaterThan(0);
  });
});
