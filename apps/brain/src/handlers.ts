import { resolve } from 'node:path';
import { timingSafeEqual } from 'node:crypto';
import { ErrorCode, LOCAL_MODEL_ERROR_CODE, PRESET_IDS, type HardwareInfo } from '@ifa/protocol';
import { RpcError, type RpcServer } from './rpc/server.js';
import { WrongKeyError, openDatabase, type Db } from './db/open.js';
import { getSetting, setSetting } from './settings/store.js';
import { appendAudit, verifyAudit } from './audit/log.js';
import { LocalModelStore, LocalStoreError, type LocalStoreDeps } from './models/local/download.js';
import { readLocalPrefs, selectTier } from './models/local/tiers.js';
import { settingsFromDb } from './tools/registry.js';
import { AgentClosedError, AgentService, type AgentServiceOptions } from './agent/service.js';
import { CATALOG } from './models/catalog.js';
import { applyPreset } from './models/roles.js';
import { usageSummary } from './models/usage.js';
import { SecretStore } from './secrets/store.js';
import { isBannerSettingKey, watchBanners } from './tasks/banners.js';
import { auditOwnerRevoke } from './tasks/grants.js';

export interface BrainContext {
  db: Db | null;
  /** Dossier des modèles locaux (`brain.init`). */
  modelsDir: string | null;
  /** Matériel transmis par le cœur à `brain.init` (sinon demandé par `hardware.probe`). */
  hardware: HardwareInfo | null;
  /** Bibliothèque des modèles locaux, créée au premier usage. */
  localModels: LocalModelStore | null;
  /** Service de l'agent, créé par `brain.init`. */
  agent: AgentService | null;
}

/** Dépendances injectables (tests : `fetch` simulé, disque simulé ; aucun réseau). */
export type HandlerDeps = Pick<LocalStoreDeps, 'fetch' | 'statfs'> & {
  /** Dépendances du service de l'agent (tests : faux modèles, faux `fetch`, dossier personnel). */
  agent?: Pick<AgentServiceOptions, 'createCloud' | 'createLocal' | 'classify' | 'fetch' | 'now' | 'timeZone' | 'home'>;
};

const sameKey = (a: string, b: string): boolean =>
  timingSafeEqual(Buffer.from(a, 'hex'), Buffer.from(b, 'hex'));

/**
 * Registers system.ping, brain.init, settings.*, audit.verify, agent.*, models.*, usage.summary
 * and the voice.utterance notification (handed to the agent).
 * brain.init called again is a no-op returning {ok:true} only if the resolved path and the key
 * both match the first call; otherwise it fails with -32603 (the brain owns exactly one database per run).
 */
export function registerHandlers(server: RpcServer, version: string, deps: HandlerDeps = {}): BrainContext {
  const ctx: BrainContext = { db: null, modelsDir: null, hardware: null, localModels: null, agent: null };
  const keys = new SecretStore(server);
  // Après l'invalidation du `SecretStore` (abonné le premier) : clients reconstruits.
  server.onNotification('secrets.changed', () => ctx.agent?.secretChanged());
  server.onNotification('screen.interrupted', ({ sessionId }) => ctx.agent?.screenInterrupted(sessionId));
  let banners: ReturnType<typeof watchBanners> | null = null;
  server.onNotification('notice.banner', (b) => banners?.notice(b));
  server.onNotification('grants.revoked', ({ automationId }) => {
    if (ctx.db) auditOwnerRevoke(ctx.db, automationId);
  });
  const agent = (): AgentService => {
    if (!ctx.agent) throw new RpcError(ErrorCode.NotInitialized, 'Brain not initialized');
    return ctx.agent;
  };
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
    let opened: Db;
    try {
      opened = openDatabase(dbPath, dbKeyHex);
    } catch (e) {
      if (e instanceof WrongKeyError) throw new RpcError(ErrorCode.DbLocked, 'Database is locked');
      throw e;
    }
    // Tout est construit avant d'engager le contexte : un échec laisse le cerveau non initialisé.
    const dir = modelsDir ? resolve(modelsDir) : null;
    let service: AgentService;
    try {
      service = new AgentService({
        ...(deps.agent ?? {}),
        db: opened,
        server,
        keys,
        modelsDir: dir,
        store: () => (ctx.modelsDir ? localModels() : null),
        hardware: hardwareInfo,
      });
    } catch (e) {
      opened.close();
      throw e;
    }
    ctx.db = opened;
    initKeyHex = dbKeyHex;
    ctx.modelsDir = dir;
    ctx.hardware = hardware ?? null;
    ctx.agent = service;
    server.markInitialized();
    // En arrière-plan, après la réponse : palier, modèle local (chargé s'il est résident).
    setImmediate(() => void service.start().catch(() => {}));
    (banners = watchBanners(server, opened)).sync();
    return { ok: true as const };
  });

  server.register('settings.get', async ({ key }) => ({ value: getSetting(db(), key) }));
  server.register('settings.set', async ({ key, value }) => {
    setSetting(db(), key, value);
    ctx.agent?.settingChanged(key);
    if (isBannerSettingKey(key)) banners?.sync();
    return { ok: true as const };
  });
  server.register('audit.verify', async () => verifyAudit(db()));

  // Bibliothèque des modèles locaux : rien n'est téléchargé sans `models.local.download`.
  const localModels = (): LocalModelStore => {
    if (!ctx.modelsDir) throw new RpcError(ErrorCode.Internal, 'dossier des modèles inconnu');
    ctx.localModels ??= new LocalModelStore(ctx.modelsDir, {
      ...deps,
      onProgress: (progress) => {
        server.notify('models.local.progress', progress);
        if (progress.state === 'done') ctx.agent?.localModelsChanged();
      },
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
      // Processus du modèle arrêté avant de retirer son fichier ; reconstruit même en cas d'échec.
      await ctx.agent?.releaseLocal(id);
      return { ok: await localModels().delete(id) };
    } catch (e) {
      return localError(e);
    } finally {
      ctx.agent?.localModelsChanged();
    }
  });

  // Agent : `agent.ask` rend la main tout de suite, le tour tourne hors de la file RPC.
  server.register('agent.ask', async (params) => {
    try {
      return agent().ask(params);
    } catch (e) {
      if (e instanceof AgentClosedError) throw new RpcError(ErrorCode.Internal, 'Agent stopped');
      throw e;
    }
  });
  server.register('agent.confirm', async ({ requestId, approved, approval, via }) => ({
    ok: agent().confirm(requestId, approved, approval, via),
  }));
  server.register('agent.cancel', async ({ turnId }) => {
    agent().cancel(turnId);
    return { ok: true as const };
  });
  server.register('agent.undo', async ({ callId }) => ({ ok: await agent().undo(callId) }));
  server.register('models.status', async () => agent().status());
  server.register('models.catalog', async () => ({
    entries: CATALOG.map((e) => ({ ...e, roles: [...e.roles] })),
    presets: Object.fromEntries(PRESET_IDS.map((id) => [id, applyPreset(id)])),
  }));
  server.register('usage.summary', async ({ days }) => ({ rows: usageSummary(db(), days) }));

  // Spoken command: audited without its text (only its length; the content belongs to the
  // memory, step 7), then handed to the agent. The answer comes back as `voice.reply` at the end
  // of the turn (or its error, in a few words), as for a typed request.
  server.register('voice.utterance', async ({ text, lang, at }) => {
    appendAudit(db(), { actor: 'user', action: 'voice.utterance', payload: { length: text.length, lang, at } });
    const request = text.trim();
    if (!request) return null;
    try {
      agent().ask({ text: request, trigger: 'voice' });
    } catch (e) {
      if (!(e instanceof AgentClosedError)) throw e;
    }
    return null;
  });

  return ctx;
}
