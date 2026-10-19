import { ErrorCode } from '@ifa/protocol';
import { RpcError, type RpcServer } from './rpc/server.js';
import { WrongKeyError, openDatabase, type Db } from './db/open.js';
import { getSetting, setSetting } from './settings/store.js';
import { verifyAudit } from './audit/log.js';

export interface BrainContext {
  db: Db | null;
}

/**
 * Registers system.ping, brain.init, settings.* and audit.verify.
 * brain.init called again with the same dbPath is a no-op returning {ok:true};
 * with a different dbPath it fails with -32603 (the brain owns exactly one database per run).
 */
export function registerHandlers(server: RpcServer, version: string): BrainContext {
  const ctx: BrainContext = { db: null };
  const db = (): Db => {
    if (!ctx.db) throw new RpcError(ErrorCode.NotInitialized, 'Brain not initialized');
    return ctx.db;
  };

  server.register('system.ping', async () => ({ pong: true as const, version }));

  server.register('brain.init', async ({ dbPath, dbKeyHex }) => {
    if (ctx.db) {
      if (ctx.db.path === dbPath) return { ok: true as const };
      throw new RpcError(ErrorCode.Internal, 'Brain already initialized with a different database');
    }
    try {
      ctx.db = openDatabase(dbPath, dbKeyHex);
    } catch (e) {
      if (e instanceof WrongKeyError) throw new RpcError(ErrorCode.DbLocked, 'Database is locked');
      throw e;
    }
    server.markInitialized();
    return { ok: true as const };
  });

  server.register('settings.get', async ({ key }) => ({ value: getSetting(db(), key) }));
  server.register('settings.set', async ({ key, value }) => {
    setSetting(db(), key, value);
    return { ok: true as const };
  });
  server.register('audit.verify', async () => verifyAudit(db()));

  return ctx;
}
