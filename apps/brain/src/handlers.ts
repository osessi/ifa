import { resolve } from 'node:path';
import { timingSafeEqual } from 'node:crypto';
import { ErrorCode, LOCAL_MODEL_ERROR_CODE, type HardwareInfo } from '@ifa/protocol';
import { RpcError, type RpcServer } from './rpc/server.js';
import { WrongKeyError, openDatabase, type Db } from './db/open.js';
import { getSetting, setSetting } from './settings/store.js';
import { verifyAudit } from './audit/log.js';
import { LocalModelStore, LocalStoreError, type LocalStoreDeps } from './models/local/download.js';
import { readLocalPrefs, selectTier } from './models/local/tiers.js';
import { settingsFromDb } from './tools/registry.js';

export interface BrainContext {
  db: Db | null;
  /** Dossier des modèles locaux (`brain.init`). */
  modelsDir: string | null;
  /** Matériel transmis par le cœur à `brain.init` (sinon demandé par `hardware.probe`). */
  hardware: HardwareInfo | null;
  /** Bibliothèque des modèles locaux, créée au premier usage. */
  localModels: LocalModelStore | null;
}

/** Dépendances injectables (tests : `fetch` simulé, disque simulé ; aucun réseau). */
export type HandlerDeps = Pick<LocalStoreDeps, 'fetch' | 'statfs'>;

const sameKey = (a: string, b: string): boolean =>
  timingSafeEqual(Buffer.from(a, 'hex'), Buffer.from(b, 'hex'));

/**
 * Registers system.ping, brain.init, settings.* and audit.verify.
 * brain.init called again is a no-op returning {ok:true} only if the resolved path and the key
 * both match the first call; otherwise it fails with -32603 (the brain owns exactly one database per run).
 */
export function registerHandlers(server: RpcServer, version: string, deps: HandlerDeps = {}): BrainContext {
  const ctx: BrainContext = { db: null, modelsDir: null, hardware: null, localModels: null };
  let initKeyHex = '';
  const db = (): Db => {
    if (!ctx.db) throw new RpcError(ErrorCode.NotInitialized, 'Brain not initialized');
    return ctx.db;
  };

  server.register('system.ping', async () => ({ pong: true as const, version }));

  server.register('brain.init', async ({ dbPath, dbKeyHex, modelsDir, hardware }) => {
    if (ctx.db) {
      if (ctx.db.path === resolve(dbPath) && sameKey(initKeyHex, dbKeyHex)) return { ok: true as const };
      throw new RpcError(ErrorCode.Internal, 'Brain already initialized with a different database or key');
    }
    try {
      ctx.db = openDatabase(dbPath, dbKeyHex);
      initKeyHex = dbKeyHex;
      ctx.modelsDir = modelsDir ? resolve(modelsDir) : null;
      ctx.hardware = hardware ?? null;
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

  // Bibliothèque des modèles locaux : rien n'est téléchargé sans `models.local.download`.
  const localModels = (): LocalModelStore => {
    if (!ctx.modelsDir) throw new RpcError(ErrorCode.Internal, 'dossier des modèles inconnu');
    ctx.localModels ??= new LocalModelStore(ctx.modelsDir, {
      ...deps,
      onProgress: (progress) => server.notify('models.local.progress', progress),
    });
    return ctx.localModels;
  };
  const hardwareInfo = async (): Promise<HardwareInfo> => (ctx.hardware ??= await server.request('hardware.probe', {}));
  const localError = (e: unknown): never => {
    if (e instanceof LocalStoreError) throw new RpcError(LOCAL_MODEL_ERROR_CODE, e.code);
    throw e;
  };

  server.register('models.local.library', async () => {
    const store = localModels();
    const hw = await hardwareInfo();
    const prefs = readLocalPrefs(settingsFromDb(db()));
    const { tier, detectedTier } = selectTier(hw, prefs);
    return { tier, detectedTier, models: store.library(hw, prefs), freeBytes: await store.freeBytes() };
  });
  server.register('models.local.download', async (params) => {
    try {
      return localModels().start(params);
    } catch (e) {
      return localError(e);
    }
  });
  server.register('models.local.cancel', async ({ id }) => ({ ok: localModels().cancel(id) }));
  server.register('models.local.delete', async ({ id }) => {
    try {
      return { ok: await localModels().delete(id) };
    } catch (e) {
      return localError(e);
    }
  });

  return ctx;
}
