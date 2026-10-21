import { mkdirSync } from 'node:fs';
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
 */
export function openDatabase(path: string, keyHex: string): Db {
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
    // Explicit even where the build defaults them on: cascades rely on the first, forgetting on the second.
    raw.pragma('foreign_keys = ON');
    raw.pragma('secure_delete = ON');
    sqliteVec.load(raw);
    const orm = drizzle(raw);
    migrate(orm, { migrationsFolder: MIGRATIONS_FOLDER });
    return { raw, orm, path: resolve(path), close: () => void raw.close() };
  } catch (e) {
    raw.close();
    throw e;
  }
}
