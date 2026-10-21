import { mkdirSync } from 'node:fs';
import { totalmem } from 'node:os';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
// `better-sqlite3` is a pnpm alias for `better-sqlite3-multiple-ciphers` (SQLCipher fork), see package.json.
// The alias is needed because drizzle's better-sqlite3 driver imports that exact package name.
import Database from 'better-sqlite3';
import { drizzle, type BetterSQLite3Database } from 'drizzle-orm/better-sqlite3';
import { migrate } from 'drizzle-orm/better-sqlite3/migrator';
import * as sqliteVec from 'sqlite-vec';

/** Replaced by `true` by build.mjs (esbuild define); undeclared when running from sources. */
declare const __IFA_BUNDLED__: boolean | undefined;

/**
 * Generated SQL migrations: `apps/brain/drizzle` from sources (src/db/open.ts),
 * `drizzle/` next to the bundle (dist/brain.mjs), where build.mjs copies it.
 */
const MIGRATIONS_FOLDER = fileURLToPath(
  new URL(typeof __IFA_BUNDLED__ !== 'undefined' && __IFA_BUNDLED__ ? './drizzle' : '../../drizzle', import.meta.url),
);

export class WrongKeyError extends Error {
  constructor() {
    super('Database key does not decrypt this database');
    this.name = 'WrongKeyError';
  }
}

export interface Db {
  /** Raw handle (better-sqlite3 API) for prepared statements and transactions. */
  readonly raw: Database.Database;
  readonly orm: BetterSQLite3Database<Record<string, never>>;
  readonly path: string;
  close(): void;
}

/**
 * Opens (or creates) the SQLCipher database at `path` with the 256-bit key `keyHex`.
 * An existing file is never recreated or modified when the key is wrong.
 * `migrationsFolder` is overridden by tests only.
 */
export function openDatabase(path: string, keyHex: string, migrationsFolder = MIGRATIONS_FOLDER): Db {
  if (!/^[0-9a-fA-F]{64}$/.test(keyHex)) throw new Error('keyHex must be 64 hex characters');
  mkdirSync(dirname(path), { recursive: true });

  const raw = new Database(path);
  try {
    raw.pragma("cipher='sqlcipher'");
    raw.pragma(`key="x'${keyHex}'"`);
    try {
      raw.prepare('SELECT count(*) FROM sqlite_master').get();
    } catch {
      throw new WrongKeyError();
    }
    raw.pragma('secure_delete = ON');
    // Takes effect on a new file only (before any table); an older file is converted later by the memory worker.
    raw.pragma('auto_vacuum = INCREMENTAL');
    sqliteVec.load(raw);
    const orm = drizzle(raw);
    // The migrator runs in one transaction, where PRAGMA foreign_keys is a no-op: with keys on, a drizzle table
    // rebuild (DROP TABLE) would cascade-delete child rows. So migrate with keys off, then verify and turn them on.
    raw.pragma('foreign_keys = OFF');
    migrate(orm, { migrationsFolder });
    if ((raw.pragma('foreign_key_check') as unknown[]).length > 0) throw new Error('Migration left foreign key violations');
    raw.pragma('foreign_keys = ON');
    sizePageCache(raw);
    return { raw, orm, path: resolve(path), close: () => void raw.close() };
  } catch (e) {
    raw.close();
    throw e;
  }
}

/**
 * Page cache in KiB: the vector search reads every vector from the encrypted file at each query, and SQLite's
 * default 2 MB holds none of them (20 000 × 768: 906 ms per search, 108 ms with 128 MB; docs/spikes/2026-10-memory.md).
 * About 4 KB per vector plus 16 MB, at most 256 MB and 10 % of the RAM.
 */
export function pageCacheKib(vectors: number, ramBytes: number): number {
  return Math.floor(Math.min(256 * 1024, 4 * vectors + 16 * 1024, ramBytes / 1024 / 10));
}

/** Sizes the page cache from the embedded memory documents; at open and after each indexing pass. Returns KiB. */
export function sizePageCache(raw: Database.Database, ramBytes = totalmem()): number {
  let vectors = 0;
  try {
    vectors = (raw.prepare("SELECT count(*) AS n FROM memory_docs WHERE embed_state = 'done'").get() as { n: number }).n;
  } catch {
    // no memory tables (test migrations): default-sized cache
  }
  const kib = pageCacheKib(vectors, ramBytes);
  raw.pragma(`cache_size = -${kib}`);
  return kib;
}
