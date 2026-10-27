import fs from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { randomUUID, timingSafeEqual } from 'node:crypto';
import { ErrorCode, LOCAL_MODEL_ERROR_CODE, PRESET_IDS, STT_ERROR_CODE, UNMUTABLE_CATEGORIES, type HardwareInfo } from '@ifa/protocol';
import { RpcError, type RpcServer } from './rpc/server.js';
import { WrongKeyError, openDatabase, type Db } from './db/open.js';
import { getSetting, setSetting } from './settings/store.js';
import { appendAudit, verifyAudit } from './audit/log.js';
import { listAudit } from './audit/list.js';
import { LocalModelStore, LocalStoreError, type LocalStoreDeps } from './models/local/download.js';
import { VoicePack } from './models/voicePack.js';
import { STT_CHOICE_KEYS, SttLibraryError, SttLibraryStore } from './models/sttLibrary.js';
import { readLocalPrefs, selectTier } from './models/local/tiers.js';
import { settingsFromDb } from './tools/registry.js';
import { AgentClosedError, AgentService, type AgentServiceOptions } from './agent/service.js';
import { CATALOG } from './models/catalog.js';
import { OpenRouterCatalog } from './models/openrouter.js';
import { applyPreset } from './models/roles.js';
import { usageSummary } from './models/usage.js';
import { SecretStore } from './secrets/store.js';
import { isBannerSettingKey, triagedNoticeSink, watchBanners } from './tasks/banners.js';
import { auditOwnerRevoke } from './tasks/grants.js';
import { TooManyRemindersError } from './daily/reminders.js';
import { adoptTimeZone } from './daily/time.js';
import { entryRule } from './daily/recap/compose.js';
import { DailyService, toAutomation, toReminder, toTask, type DailyServiceOptions } from './daily/service.js';
import { RUN_NOW_TURN_FR } from './agent/prompts.fr.js';
import { receiveDrop } from './files/ingest.js';
import { FILES_FR } from './files/phrases.fr.js';
import { answered as callAnswered, ringing as callRinging } from './calls/ringing.js';
import { polishDictation } from './dictation/polish.js';
import { MeetingCalendar } from './meetings/calendar.js';
import { addMeetingTasks, deleteMeeting, getMeeting, ingestMeeting, listMeetings, meetingMarkdown, renameSpeaker, resumeMeetingNotes, type MeetingDeps } from './meetings/service.js';
import { recordSessions } from './memory/activity.js';
import { askAboutTurn } from './memory/askAbout.js';
import type { MemoryService } from './memory/service.js';
import { IntentBus } from './triggers/bus.js';
import { loadPolicy } from './legba/policy.js';
import { EgressProxy } from './modules/proxy.js';
import { ModuleService } from './modules/service.js';
import { supervisorHttpAuth, supervisorModules } from './modules/store.js';
import { ModuleSupervisor, moduleSecrets, type SupervisorDeps } from './modules/supervisor.js';
import { log } from './log.js';

export interface BrainContext {
  db: Db | null;
  /** Dossier des modèles locaux (`brain.init`). */
  modelsDir: string | null;
  /** Matériel transmis par le cœur à `brain.init` (sinon demandé par `hardware.probe`). */
  hardware: HardwareInfo | null;
  /** Bibliothèque des modèles locaux, créée au premier usage. */
  localModels: LocalModelStore | null;
  /** Voice pack (files in `modelsDir`, the core's voice models folder), created on first use. */
  voicePack: VoicePack | null;
  /** Transcription model library (files in `modelsDir`), created on first use. */
  sttLibrary: SttLibraryStore | null;
  /** Service de l'agent, créé par `brain.init`. */
  agent: AgentService | null;
  /** Reminders, tasks, notices and the panel, created by `brain.init`. */
  daily: DailyService | null;
  /** The memory (owned by the agent service), created by `brain.init`. */
  memory: MemoryService | null;
  /** Every intent (asks, taps, hotkeys) goes through it; created by `brain.init`. */
  bus: IntentBus | null;
  /** The owner's modules (« Bô »): install and management, created by `brain.init`. */
  modules: ModuleService | null;
  /** Stops module processes and the egress proxy (the core left). */
  closeModules: () => Promise<void>;
}

/** Dépendances injectables (tests : `fetch` simulé, disque simulé ; aucun réseau). */
export type HandlerDeps = Pick<LocalStoreDeps, 'fetch' | 'statfs'> & {
  /** Dépendances du service de l'agent (tests : faux modèles, faux `fetch`, dossier personnel). */
  agent?: Pick<AgentServiceOptions, 'createCloud' | 'createLocal' | 'classify' | 'fetch' | 'now' | 'timeZone' | 'home' | 'memory' | 'modules'>;
  daily?: Pick<DailyServiceOptions, 'now' | 'timeZone' | 'setTimer' | 'clearTimer'>;
  /** Tests: module processes spawned without the sandbox, the module host's path. */
  modules?: Pick<SupervisorDeps, 'spawn' | 'http'> & { hostPath?: string };
};

const MAX_AHEAD_MS = 5 * 365 * 86_400_000;
/** `tasks.list` answers at most this many (protocol cap). */
const TASKS_LIST_MAX = 100;

const sameKey = (a: string, b: string): boolean =>
  timingSafeEqual(Buffer.from(a, 'hex'), Buffer.from(b, 'hex'));

/**
 * Registers system.ping, brain.init, settings.*, audit.verify, audit.list, agent.*, models.*, usage.summary,
 * the voice.utterance notification (handed to the agent) and the activity.sessions notification.
 * brain.init called again is a no-op returning {ok:true} only if the resolved path and the key
 * both match the first call; otherwise it fails with -32603 (the brain owns exactly one database per run).
 */
export function registerHandlers(server: RpcServer, version: string, deps: HandlerDeps = {}): BrainContext {
  const ctx: BrainContext = {
    db: null,
    modelsDir: null,
    hardware: null,
    localModels: null,
    voicePack: null,
    sttLibrary: null,
    agent: null,
    daily: null,
    memory: null,
    bus: null,
    modules: null,
    closeModules: async () => {},
  };
  const keys = new SecretStore(server);
  // Après l'invalidation du `SecretStore` (abonné le premier) : clients reconstruits.
  server.onNotification('secrets.changed', () => ctx.agent?.secretChanged());
  server.onNotification('system.timezone', ({ tz }) => {
    if (!adoptTimeZone(tz)) return log.warn('unknown time zone ignored');
    ctx.daily?.timeZoneChanged();
  });
  server.onNotification('system.power', ({ state, at }) => ctx.daily?.power(state, at));
  server.onNotification('system.app_activated', ({ bundleId, at, ownAction }) => ctx.daily?.systemEvent({ kind: 'app_opened', bundleId, at, ownAction }));
  server.onNotification('system.file_added', ({ folder, name, at, ownAction }) => ctx.daily?.systemEvent({ kind: 'file_added', folder, name, at, ownAction }));
  server.onNotification('system.folder_denied', ({ folder }) => ctx.daily?.folderDenied(folder));
  server.onNotification('screen.interrupted', ({ sessionId }) => ctx.agent?.screenInterrupted(sessionId));
  // Before `brain.init` the report is lost; the core sends it again when the brain is ready.
  server.onNotification('triggers.hardware', (report) => ctx.bus?.hardware(report));
  const bus = (): IntentBus => {
    if (!ctx.bus) throw new RpcError(ErrorCode.NotInitialized, 'Brain not initialized');
    return ctx.bus;
  };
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
  const daily = (): DailyService => {
    if (!ctx.daily) throw new RpcError(ErrorCode.NotInitialized, 'Brain not initialized');
    return ctx.daily;
  };
  const db = (): Db => {
    if (!ctx.db) throw new RpcError(ErrorCode.NotInitialized, 'Brain not initialized');
    return ctx.db;
  };

  // Activity sessions (local-only data): stored, never logged with their content.
  server.onNotification('activity.sessions', ({ sessions }) => {
    if (!ctx.db) return;
    try {
      recordSessions(ctx.db, sessions, Date.now());
    } catch (e) {
      log.error(`activity.sessions not stored (${e instanceof Error ? e.name : 'error'})`);
    }
  });

  // Dropped files: the drop is the owner's act; their content is untrusted (tainted `file` episodes).
  server.onNotification('files.dropped', ({ paths, via }) => {
    const opened = ctx.db;
    const service = ctx.agent;
    // Not stored before the database opens: the orb says so instead of letting « Donné à Ifa » stand.
    if (!opened || !service) {
      server.notify('orb.chip', { text: FILES_FR.chipUnavailable });
      return;
    }
    void receiveDrop(paths, via, {
      db: opened,
      settings: settingsFromDb(opened),
      now: Date.now,
      kick: () => service.memory.kick('episode'),
      describeImage: (image, localOnly) => service.describeImage(image, localOnly),
      server,
    }).catch((e) => log.warn('dropped files not stored:', e instanceof Error ? e.name : 'error'));
  });

  server.register('system.ping', async () => ({ pong: true as const, version }));

  server.register('brain.init', async ({ dbPath, dbKeyHex, modelsDir, hardware }) => {
    if (ctx.db) {
      if (ctx.db.path === resolve(dbPath) && sameKey(initKeyHex, dbKeyHex)) {
        // A core that (re)connects learns the do-not-disturb state again.
        setImmediate(() => {
          ctx.daily?.syncDnd();
          ctx.daily?.syncSendGrants();
        });
        return { ok: true as const };
      }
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
    let dailyService: DailyService;
    let moduleService: ModuleService;
    let supervisor: ModuleSupervisor;
    let proxy: EgressProxy | null = null;
    try {
      // Holds nothing until `start`: no timer, no event.
      dailyService = new DailyService({ ...(deps.daily ?? {}), db: opened, server, settings: settingsFromDb(opened) });
      // Modules live next to the database; Ifa's other data there is denied to them.
      const appData = dirname(resolve(dbPath));
      const modulesDir = join(appData, 'modules');
      fs.mkdirSync(modulesDir, { recursive: true, mode: 0o700 });
      const home = deps.agent?.home;
      supervisor = new ModuleSupervisor({
        modules: supervisorModules(opened, home, deps.modules?.hostPath),
        secrets: moduleSecrets(keys),
        proxy: null,
        // Started on the first module that needs network: no listening socket otherwise.
        startProxy: async () => {
          proxy = new EgressProxy();
          return { egress: proxy, port: await proxy.start() };
        },
        dirs: {
          modules: modulesDir,
          get ifaData() {
            return fs
              .readdirSync(appData)
              .filter((n) => n !== 'modules')
              .map((n) => join(appData, n));
          },
        },
        now: Date.now,
        reloadTools: () => ctx.agent?.reloadTools(),
        notice: (text) =>
          void ctx.daily
            ?.submitNotice({ id: randomUUID(), source: 'ifa', at: Date.now(), importance: 'important', title: text, body: null, sender: null, speechUnsafe: false })
            .catch(() => {}),
        deniedPaths: () => loadPolicy(opened, home).deniedPaths,
        httpAuth: supervisorHttpAuth((id) => ctx.modules?.configOf(id) ?? null, keys),
        ...(deps.modules?.spawn ? { spawn: deps.modules.spawn } : {}),
        ...(deps.modules?.http ? { http: deps.modules.http } : {}),
      });
      moduleService = new ModuleService({
        db: opened,
        supervisor,
        settings: settingsFromDb(opened),
        modulesDir,
        reloadTools: () => ctx.agent?.reloadTools(),
        ...(home ? { home } : {}),
        ...(deps.modules?.hostPath ? { hostPath: deps.modules.hostPath } : {}),
      });
      service = new AgentService({
        daily: dailyService,
        automations: dailyService,
        modules: supervisor,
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
    ctx.daily = dailyService;
    dailyService.configureRecap({ tools: service.toolDeps, pick: (o) => service.triageModel(o), screenReader: () => service.screenReader });
    dailyService.configureAutomations(service);
    ctx.memory = service.memory;
    ctx.modules = moduleService;
    ctx.closeModules = async () => {
      await supervisor.stopAll();
      await (proxy as EgressProxy | null)?.close();
    };
    ctx.bus = new IntentBus({
      dnd: { toggle: async () => dailyService.toggleDnd() },
      db: opened,
      settings: settingsFromDb(opened),
      agent: service,
      core: server,
      emit: (ev) => server.notify('agent.event', ev),
      now: Date.now,
    });
    server.markInitialized();
    // En arrière-plan, après la réponse : palier, modèle local (chargé s'il est résident).
    setImmediate(() => {
      // Then the meeting summaries a stopped brain left unfinished, once `start` loaded the local model.
      void service
        .start()
        .catch(() => {})
        .then(() => {
          service.logModels();
          return resumeMeetingNotes(meetingDeps());
        })
        .catch((e) => log.warn('meeting notes not resumed:', e instanceof Error ? e.name : 'error'));
      dailyService.start();
      // Calendar meetings with a video link: the core may propose to record them.
      new MeetingCalendar({ server, settings: settingsFromDb(opened), now: Date.now }).start();
    });
    const noticeSink = triagedNoticeSink({ db: opened, settings: settingsFromDb(opened), pick: (o) => service.triageModel(o), submit: (n) => dailyService.submitNotice(n) });
    (banners = watchBanners(server, opened, noticeSink)).sync();
    return { ok: true as const };
  });

  server.register('settings.get', async ({ key }) => ({ value: getSetting(db(), key) }));
  server.register('settings.set', async ({ key, value }) => {
    setSetting(db(), key, value);
    ctx.agent?.settingChanged(key);
    ctx.bus?.settingChanged(key);
    if (isBannerSettingKey(key)) banners?.sync();
    return { ok: true as const };
  });
  server.register('audit.verify', async () => verifyAudit(db()));
  server.register('audit.list', async (p) => listAudit(db(), p ?? {}));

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

  // Voice pack: downloaded only on request, into the core's voice models folder.
  const voicePack = (): VoicePack => {
    if (!ctx.modelsDir) throw new RpcError(ErrorCode.Internal, 'dossier des modèles inconnu');
    ctx.voicePack ??= new VoicePack(ctx.modelsDir, {
      ...deps,
      onProgress: (progress) => server.notify('models.local.progress', progress),
      onReady: () => server.notify('voice.models_ready', {}),
    });
    return ctx.voicePack;
  };
  const profile = () => readLocalPrefs(settingsFromDb(db())).profile;
  server.register('models.voice_pack.status', async () => voicePack().status(profile()));
  server.register('models.voice_pack.download', async () => voicePack().download(profile()));
  server.register('models.voice_pack.cancel', async () => ({ ok: voicePack().cancel() }));

  // Transcription library: models for dictation and meetings, downloaded only on the owner's click.
  const sttLibrary = (): SttLibraryStore => {
    if (!ctx.modelsDir) throw new RpcError(ErrorCode.Internal, 'dossier des modèles inconnu');
    ctx.sttLibrary ??= new SttLibraryStore(ctx.modelsDir, {
      ...deps,
      onProgress: (progress) => server.notify('models.local.progress', progress),
    });
    return ctx.sttLibrary;
  };
  const sttRefusal = async <T>(run: () => Promise<T>): Promise<T> => {
    try {
      return await run();
    } catch (e) {
      if (e instanceof SttLibraryError) throw new RpcError(STT_ERROR_CODE, e.code);
      throw e;
    }
  };
  server.register('models.stt.list', async () => sttLibrary().list(await hardwareInfo(), settingsFromDb(db()), profile()));
  server.register('models.stt.download', async ({ id, acceptPersonal }) => sttRefusal(async () => sttLibrary().download(id, await hardwareInfo(), acceptPersonal === true)));
  server.register('models.stt.cancel', async ({ id }) => ({ ok: sttLibrary().cancel(id) }));
  server.register('models.stt.delete', async ({ id }) =>
    sttRefusal(async () => {
      const ok = await sttLibrary().delete(id, profile());
      for (const key of Object.values(STT_CHOICE_KEYS)) if (getSetting(db(), key) === id) setSetting(db(), key, null);
      return { ok };
    }),
  );
  server.register('models.stt.choose', async ({ use, id }) =>
    sttRefusal(async () => {
      sttLibrary().validateChoice(use, id, await hardwareInfo());
      setSetting(db(), STT_CHOICE_KEYS[use], id);
      return { ok: true as const };
    }),
  );

  // Agent : `agent.ask` rend la main tout de suite, le tour tourne hors de la file RPC.
  server.register('agent.ask', async (params) => {
    try {
      return bus().ask(params);
    } catch (e) {
      if (e instanceof AgentClosedError) throw new RpcError(ErrorCode.Internal, 'Agent stopped');
      throw e;
    }
  });
  // « Demander à Ifa » (memory graph; the core checked the window, the owner's click and the unlock): the label is
  // read here, never taken from the window.
  server.register('agent.ask_about', async ({ nodeId }) => {
    const node = memory().graph({ ids: [nodeId] }).nodes.find((n) => n.id === nodeId);
    if (!node) throw new RpcError(ErrorCode.InvalidParams, 'Unknown node');
    try {
      return bus().ask(askAboutTurn(node));
    } catch (e) {
      if (e instanceof AgentClosedError) throw new RpcError(ErrorCode.Internal, 'Agent stopped');
      throw e;
    }
  });
  // Zone capture (core): the owner's sensitive apps before it captures, then a question about the zone.
  server.register('screen.sensitive_apps', async () => ({ apps: agent().sensitiveApps() }));
  server.register('screen.ask_image', async (p) => agent().askImage(p));
  server.register('triggers.config', async () => bus().config());
  server.register('triggers.fire', async (params) => bus().fire(params));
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
  const openRouter = new OpenRouterCatalog(deps.fetch);
  server.register('models.openrouter_catalog', async () => {
    try {
      return { models: await openRouter.list() };
    } catch {
      throw new RpcError(ErrorCode.Internal, 'OpenRouter unreachable');
    }
  });
  server.register('usage.summary', async ({ days }) => ({ rows: usageSummary(db(), days) }));

  // Memory window (the core checks the owner's unlock first). Lists stay under the 1 MB frame.
  const memory = (): MemoryService => {
    if (!ctx.memory) throw new RpcError(ErrorCode.NotInitialized, 'Brain not initialized');
    return ctx.memory;
  };
  server.register('memory.search', async (p) => memory().search(p));
  server.register('memory.list', async (p) => memory().list(p));
  server.register('memory.get', async (p) => memory().get(p));
  server.register('memory.update', async (p) => memory().update(p));
  server.register('memory.forget', async ({ targets }) => memory().forget(targets));
  server.register('memory.pin', async (p) => memory().pin(p));
  server.register('memory.merges', async () => memory().merges());
  server.register('memory.merge', async (p) => memory().merge(p));
  server.register('memory.export', async (p) => memory().export(p));
  server.register('memory.screen_time', async ({ ranges }) => memory().screenTimeDays(ranges));
  server.register('memory.graph', async (p) => memory().graph(p));
  server.register('memory.stats', async () => memory().stats());

  // Spoken command: audited without its text (only its length; the content belongs to the
  // memory, step 7), then handed to the agent. The answer is spoken (`legba/speech.ts`) at the end
  // of the turn (or its error, in a few words), as for a typed request.
  server.register('voice.utterance', async ({ text, lang, at, unverified }) => {
    // Never the text: its length only.
    log.info(`voice.utterance received (${text.length} chars${unverified ? ', unverified answer' : ''})`);
    appendAudit(db(), {
      actor: 'user',
      action: 'voice.utterance',
      payload: { length: text.length, lang, at, ...(unverified ? { unverified: true } : {}) },
    });
    // Not checked against the voiceprint: never a command, only the pending reminder's own actions.
    if (unverified) {
      ctx.daily?.answer(text);
      return null;
    }
    const request = text.trim();
    if (!request) return null;
    try {
      bus().ask({ text: request, trigger: 'voice' });
    } catch (e) {
      if (!(e instanceof AgentClosedError)) throw e;
    }
    return null;
  });

  // Daily: the owner's own actions from the interface (`by: 'user'`, always speakable).
  const futureAt = (at: number) => {
    const now = deps.daily?.now?.() ?? Date.now();
    if (at <= now || at > now + MAX_AHEAD_MS) throw new RpcError(ErrorCode.InvalidParams, 'Invalid params');
    return at;
  };
  const invalid = (e: unknown): never => {
    if (e instanceof RangeError || e instanceof TooManyRemindersError) throw new RpcError(ErrorCode.InvalidParams, 'Invalid params');
    throw e;
  };
  server.register('reminders.list', async ({ status, limit }) => ({ items: daily().listReminders(status, limit).map(toReminder) }));
  server.register('reminders.create', async ({ title, at, prealertMin, channel, recurrence }) => {
    try {
      const row = daily().createReminder({
        title,
        at: futureAt(at),
        ...(prealertMin !== undefined ? { prealertMin } : {}),
        ...(channel ? { channel } : {}),
        ...(recurrence ? { recurrence } : {}),
        createdBy: 'user',
        speechUnsafe: false,
        turnId: null,
      });
      return { id: row.id };
    } catch (e) {
      return invalid(e);
    }
  });
  server.register('reminders.act', async ({ id, action, minutes, at }) => {
    const act =
      action === 'snooze'
        ? { action, minutes: minutes! }
        : action === 'reschedule'
          ? { action, at: futureAt(at!) }
          : { action };
    return { ok: daily().actOnReminder(id, act, 'user') !== null };
  });
  server.register('recap.get', async (params) => ({ recap: daily().recap(params?.id) }));
  // Answers at once; the panel learns the end from `daily.event {kind:'recap_ready'}`.
  server.register('recap.run', async () => {
    const { id, done } = daily().startRecap('manual');
    done.catch((e) => log.warn('recap failed', { error: e instanceof Error ? e.name : 'unknown' }));
    return { id };
  });
  // Notice card « mute »: that sender of that source only.
  server.register('notice.mute', async ({ noticeId }) => ({ ok: daily().muteNotice(noticeId) }));
  // Panel button « Ne plus m’en parler »: the same rule as `recap_mute`.
  server.register('recap.feedback', async ({ recapId, entryId, mute }) => {
    const entry = daily().recap(recapId)?.entries.find((e) => e.id === entryId);
    const rule = entry ? entryRule(entry, mute) : null;
    // Ifa's own items are acted on themselves; an important category is muted per sender only.
    if (!rule || rule.source === 'ifa' || (rule.senderKey === null && rule.category !== null && UNMUTABLE_CATEGORIES.has(rule.category))) return { ok: false };
    daily().addMuteRule(rule, 'user');
    return { ok: true };
  });
  server.register('tasks.list', async ({ status }) => ({ items: daily().listTasks(status, TASKS_LIST_MAX).map(toTask) }));
  server.register('tasks.add', async ({ title, dueAt, notes }) => {
    try {
      return { id: daily().addTask({ title, dueAt: dueAt ?? null, notes: notes ?? null, createdBy: 'user', speechUnsafe: false }).id };
    } catch (e) {
      return invalid(e);
    }
  });
  server.register('tasks.update', async ({ id, ...patch }) => ({ ok: daily().updateTask(id, patch, 'user') }));
  server.register('tasks.remove', async ({ id }) => ({ ok: daily().removeTask(id, 'user') }));
  server.register('panel.snapshot', async () => daily().snapshot());
  server.register('automations.list', async () => ({
    items: daily()
      .listAutomations()
      .map((a) => toAutomation(a, daily().lastRun(a.id))),
  }));
  // The owner's click. « Lancer maintenant » is an owner turn with the stored words: every card shows as usual.
  server.register('automations.act', async ({ id, action }) => {
    const d = daily();
    if (action === 'pause' || action === 'resume') return { ok: d.setAutomationState(id, action === 'pause' ? 'paused' : 'active', 'user') };
    if (action === 'delete') return { ok: d.removeAutomation(id, 'user') };
    const a = d.listAutomations().find((x) => x.id === id);
    if (!a) return { ok: false };
    appendAudit(db(), { actor: 'user', action: 'automation.acted', payload: { id, action } });
    try {
      agent().ask({ text: RUN_NOW_TURN_FR(a.title, a.instruction), trigger: 'text' });
    } catch (e) {
      if (e instanceof AgentClosedError) return { ok: false };
      throw e;
    }
    return { ok: true };
  });
  // Modules (« Bô »): the core accepts these only from the settings window (the owner's clicks).
  const modules = (): ModuleService => {
    if (!ctx.modules) throw new RpcError(ErrorCode.NotInitialized, 'Brain not initialized');
    return ctx.modules;
  };
  server.register('modules.list', async () => ({ items: modules().list() }));
  server.register('modules.discover', async ({ draft }) => modules().discover(draft));
  server.register('modules.install', async ({ draft, approval }) => ({ ok: true as const, ...(await modules().install(draft, approval)) }));
  server.register('modules.update', async (p) => {
    await modules().update(p);
    return { ok: true };
  });
  server.register('modules.remove', async ({ id }) => {
    await modules().remove(id);
    return { ok: true };
  });
  server.register('modules.review_pins', async ({ id }) => modules().reviewPins(id));
  server.register('modules.log', async ({ id }) => ({ lines: modules().log(id) }));

  server.register('notify.dnd', async ({ until }) => {
    daily().setDnd(until);
    return { ok: true as const };
  });

  // Meeting notes: the transcript is untrusted text, stored in this encrypted database before the core deletes the
  // audio; summary, tasks and memory follow the `meetings` source's policy.
  const meetingDeps = (): MeetingDeps => {
    const opened = db();
    const service = agent();
    const panel = daily();
    return {
      db: opened,
      settings: settingsFromDb(opened),
      now: Date.now,
      kick: () => service.memory.kick('episode'),
      pick: (o) => service.triageModel(o),
      addTask: (t) => panel.addTask(t),
      forget: (ids) => void service.memory.forget(ids.map((id) => ({ kind: 'episode' as const, id }))),
      feed: (e) => panel.feed.record(e),
    };
  };
  server.register('meeting.ready', async (p) => {
    const { id, done } = ingestMeeting(p, meetingDeps());
    void done;
    return { id };
  });
  server.register('meetings.list', async (p) => ({ items: listMeetings(db(), p?.limit) }));
  server.register('meetings.get', async ({ id }) => ({ meeting: getMeeting(db(), id) }));
  server.register('meetings.rename_speaker', async ({ id, speaker, name }) => ({ ok: renameSpeaker(id, speaker, name, meetingDeps()) }));
  server.register('meetings.delete', async ({ id }) => ({ ok: deleteMeeting(id, meetingDeps()) }));
  server.register('meetings.add_tasks', async ({ id, index }) => ({ added: addMeetingTasks(id, index, meetingDeps()) }));
  server.register('meetings.markdown', async ({ id }) => ({ markdown: meetingMarkdown(db(), id) }));

  // Incoming calls: the brain answers with the owner's settings and the phrase; names never audited.
  server.register('calls.ringing', async (p) => {
    const opened = db();
    const service = daily();
    return callRinging(p, { db: opened, get: (key) => getSetting(opened, key), dndOn: () => service.dndOn() });
  });
  server.onNotification('calls.answered', (p) => {
    if (ctx.db) callAnswered(ctx.db, p);
  });

  // Dictation clean-up: the text is data for one tool-less call, never stored or logged.
  server.register('dictation.polish', async (p) => {
    const opened = db();
    const service = agent();
    return polishDictation(p, { db: opened, settings: settingsFromDb(opened), pick: (o) => service.triageModel(o), now: Date.now });
  });

  return ctx;
}
