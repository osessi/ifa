import { randomUUID } from 'node:crypto';
import { type AgentEventMessage, type HardwareInfo, type ModelsStatus } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { CapturedTurn, MemoryHooks } from '../memory/capture.js';
import { LocalEmbedder, type Embedder } from '../memory/embedding/embedder.js';
import { selectEmbeddingModel } from '../memory/embedding/models.js';
import type { MemoryModelEnv } from '../memory/models.js';
import { MemoryService } from '../memory/service.js';
import { readMemorySettings } from '../memory/settings.js';
import type { Db } from '../db/open.js';
import type { JobHandle } from '../daily/feed.js';
import { pickTriageModel, type TriageModel } from '../daily/models.js';
import type { DailyService } from '../daily/service.js';
import { ConfirmBroker } from '../legba/confirm.js';
import { speak as speakAloud, speakTemplate, speakable } from '../legba/speech.js';
import { loadPolicy } from '../legba/policy.js';
import { loadLocalOnlySources } from '../legba/untrusted.js';
import { sensitiveApps, settingsPolicyOf } from '../tasks/policy.js';
import { askImage, type AskImageParams, type AskImageResult } from '../screen/askImage.js';
import { isOwnerTrigger, TaskReader } from '../tasks/reader.js';
import { ScreenInterrupts } from '../screen/loop.js';
import { log } from '../log.js';
import type { CloudModelConfig } from '../models/cloud.js';
import { modelInfo, readCustomModels, resolveApiKey, type KeySource } from '../models/custom.js';
import { classify as classifyLocal, type Route } from '../models/local/classifier.js';
import type { LocalModelStore } from '../models/local/download.js';
import { LocalLlama, type LocalLlamaOptions } from '../models/local/llama.js';
import { readLocalPrefs, selectTier, suggestedTierFor, type LocalPrefs, type TierSelection } from '../models/local/tiers.js';
import { readPreset, readRolesConfig, resolveRole, visionCapable } from '../models/roles.js';
import { ModelError, type ModelClient, type Role } from '../models/types.js';
import { capReached, recordUsage } from '../models/usage.js';
import { IMAGE_DESCRIPTION_SYSTEM_FR } from '../files/phrases.fr.js';
import type { RpcServer } from '../rpc/server.js';
import { moduleToolSpecs, type ModuleConnections } from '../modules/adapter.js';
import { disabledBuiltinTools } from '../modules/builtin.js';
import { listModules } from '../modules/store.js';
import { eventTurn, type SystemEvent } from '../triggers/events.js';
import { createRegistry, settingsFromDb, type ToolRegistry } from '../tools/registry.js';
import type { AutomationApi, SettingsReader, ToolDeps } from '../tools/types.js';
import type { StandingGrant } from '../legba/gate.js';
import type { Trigger } from './conversation.js';
import { UndoStore, runTurn, type LoopDeps, type TurnResult } from './loop.js';
import { AGENT_ERRORS_FR, AGENT_VOICE_ERRORS_FR, SCHEDULED_TURN_FR } from './prompts.fr.js';
import { ModelClients, keyRefOf, localReady, modelOnline, usableRoles, type KeyRef, type LocalModel } from './router.js';

/** Demande refusée : le service est arrêté (`close`). */
export class AgentClosedError extends Error {
  constructor() {
    super('service de l’agent arrêté');
    this.name = 'AgentClosedError';
  }
}

export { SPOKEN_REPLY_MAX_CHARS, spokenReply, spokenText } from '../legba/speech.js';

/** Délai d'une annulation (`agent.undo`) : un déplacement du cœur. */
export const UNDO_TIMEOUT_MS = 15_000;

/**
 * Modèle local tel que le service le gère (`LocalLlama`, ou un faux en test). `retire` : retrait
 * définitif d'une instance remplacée (plus jamais chargée).
 */
export type ServiceLocalModel = LocalModel & { load?(): Promise<void>; unload?(): Promise<void>; retire?(): Promise<void> };

/** Retire une instance remplacée : jamais rechargée, déchargée dès qu'aucun appel ne la tient. */
const retire = (m: ServiceLocalModel): Promise<void> => (m.retire ? m.retire() : (m.unload?.() ?? Promise.resolve()));

/** Réglages dont un changement reconstruit les clients en ligne. */
const CLIENT_KEYS = new Set(['models.roles', 'models.custom', 'models.ollama.base_url']);
/** Réglages dont un changement reconstruit le modèle local. */
const isLocalKey = (key: string) => key === 'resources.profile' || key.startsWith('models.local.');

export interface AgentServiceOptions {
  db: Db;
  /** Événements (`agent.event`) et appels du cœur. */
  server: Pick<RpcServer, 'notify' | 'request'>;
  /** Clés (`SecretStore`). */
  keys: KeySource;
  /** Dossier des modèles (`brain.init`) ; `null` : aucun modèle local. */
  modelsDir: string | null;
  /** Bibliothèque locale (`null` sans dossier des modèles). */
  store: () => LocalModelStore | null;
  hardware: () => Promise<HardwareInfo>;
  /** Tests : faux modèles en ligne ; défaut `createCloudModel`. */
  createCloud?: (cfg: CloudModelConfig) => ModelClient;
  /** Tests : faux modèle local ; défaut `new LocalLlama` (processus séparé). */
  createLocal?: (opts: LocalLlamaOptions) => ServiceLocalModel;
  classify?: (text: string, signal: AbortSignal) => Promise<Route>;
  /** `fetch` des outils (météo) et des fournisseurs ; défaut global. */
  fetch?: typeof fetch;
  now?: () => Date;
  timeZone?: string;
  /** Dossier personnel des chemins interdits de Legba ; défaut `os.homedir()`. */
  home?: string;
  /** Reminders and tasks for the tools; each turn shows as a job and its tool calls in the action feed. */
  daily?: Pick<DailyService, 'jobs' | 'feed'> & NonNullable<ToolDeps['daily']>;
  /** Automations for their tools. */
  automations?: AutomationApi;
  /** Standing send grants of the core (step 5 wires it); default: none, so an automation never sends alone. */
  standing?: StandingGrant;
  /** Tests: told when each turn starts and ends, in place of the memory worker. */
  memory?: MemoryHooks;
  /** Module processes (the supervisor); absent: installed modules give no tools. */
  modules?: ModuleConnections;
}

/** Characters of the request shown as the job label (memory only). */
const JOB_LABEL_CHARS = 60;

export interface AskParams {
  text: string;
  trigger: Exclude<Trigger, 'schedule' | 'event'>;
  conversationId?: string;
  /** The text carries external data from this source (`agent.ask_about`): the turn starts tainted. */
  untrustedSource?: string;
  /** The text carries local-only data: the turn never reaches an online model. */
  localOnly?: boolean;
}

/** An automation's turn (`AutomationRunner`). */
export interface ScheduledParams {
  automationId: string;
  runId: string;
  title: string;
  /** The owner's stored words, verbatim. */
  instruction: string;
  signal: AbortSignal;
  /** An event automation's run: what happened, given to the turn as untrusted data. */
  event?: SystemEvent;
}

export interface ScheduledResult {
  /** `interrupted`: an owner turn (or `close`) stopped it; `failed`: the turn ended on an error. */
  status: 'done' | 'interrupted' | 'failed';
  text: string;
  speechUnsafe: boolean;
  localOnly: boolean;
  waiting: { tool: string; summary: string }[];
  conversationId: string | null;
}

/** `speechUnsafe`: the answer drew on external content not cleared for speech (never read it aloud). */
type DoneListener = (turnId: string, text: string, trigger: Trigger, speechUnsafe: boolean) => void;

interface RunningTurn {
  turnId: string;
  controller: AbortController;
  /** Résolue quand le tour est entièrement terminé (messages enregistrés). */
  settled: Promise<void>;
  /** Suspicious external content entered the turn: its reply is never read aloud verbatim. */
  suspicious: boolean;
  job: JobHandle | null;
  /** An automation's turn: no bubble, no voice, never a confirmation card. */
  scheduled?: true;
}

/**
 * Service de l'agent : `ask` rend la main tout de suite, le tour tourne détaché (hors de la
 * file RPC) et émet ses événements par `agent.event`. Un seul tour à la fois : une nouvelle
 * demande annule le tour en cours (« le dernier mot gagne ») et ne commence qu'une fois celui-ci
 * terminé et ses messages enregistrés (l'historique repris suppose des tours successifs).
 * Rien n'est rejoué au démarrage : une confirmation restée en attente est perdue, donc refusée.
 */
export class AgentService {
  private readonly db: Db;
  private readonly settings: SettingsReader;
  private readonly broker: ConfirmBroker;
  private readonly undoStore: UndoStore;
  private readonly clients: ModelClients;
  /** Rebuilt by `reloadTools`; a running turn keeps the one it started with (`loopDeps`). */
  private registry: ToolRegistry;
  /** What the tools reach the core, the network and the settings through (also the recap's weather and calendar). */
  readonly toolDeps: ToolDeps;
  /** `screen.interrupted`, routed to the screen task that owns the session. */
  private readonly interrupts = new ScreenInterrupts();
  /** Screen reads for the recap (step 6 `ScreenReader`, wired at the merge) and `screen_read`. */
  readonly screenReader = new TaskReader();
  private readonly listeners: DoneListener[] = [];
  private readonly now: () => Date;
  private current: RunningTurn | null = null;
  /** Dernier tour lancé : le suivant attend sa fin. */
  private tail: Promise<void> = Promise.resolve();
  private local: ServiceLocalModel | null = null;
  /** Modèles de la bibliothèque tenant un rôle (`provider: 'local'`), autres que `local_simple`. */
  private readonly roleLocals = new Map<string, ServiceLocalModel>();
  private selection: { sel: TierSelection; prefs: LocalPrefs; hardware: HardwareInfo } | null = null;
  private localChain: Promise<void> = Promise.resolve();
  /** Paramètres du modèle local construit : identiques, il est gardé (pas de rechargement). */
  private localKey: string | null = null;
  private closed = false;
  /** Memory: tools, automatic recall, capture and the background worker. */
  readonly memory: MemoryService;
  private embedderInstance: { key: string; embedder: Embedder } | null = null;
  /** Last power reading (the embedder's thread count). */
  private onBattery = false;
  /**
   * Modèle local vu par les tours : délègue à l'instance du moment, pour qu'un tour en cours
   * passe au modèle reconstruit (l'ancien, retiré, n'est jamais rechargé).
   */
  private readonly localView: LocalModel;

  constructor(private readonly opts: AgentServiceOptions) {
    this.db = opts.db;
    this.settings = settingsFromDb(opts.db);
    this.now = opts.now ?? (() => new Date());
    const emit = (ev: AgentEventMessage) => this.emit(ev);
    this.broker = new ConfirmBroker(emit, () => this.now().getTime());
    this.undoStore = new UndoStore(() => this.now().getTime());
    this.clients = new ModelClients({
      keys: opts.keys,
      settings: this.settings,
      ...(opts.createCloud ? { create: opts.createCloud } : {}),
      ...(opts.fetch ? { fetch: opts.fetch } : {}),
      localFor: (id) => this.localFor(id),
    });
    const service = this;
    this.localView = {
      kind: 'local',
      provider: 'local',
      online: false,
      get modelId() {
        return service.local?.modelId ?? 'local';
      },
      state: () => this.local?.state() ?? 'absent',
      complete: (req) => this.local?.complete(req) ?? Promise.reject(new ModelError('provider', 'aucun modèle local')),
    };
    this.memory = new MemoryService({
      db: opts.db,
      server: opts.server,
      embedderFor: () => this.embedder(),
      env: this.memoryEnv(),
      settings: this.settings,
      power: () => this.power(),
      now: () => this.now().getTime(),
      ...(opts.timeZone ? { timeZone: opts.timeZone } : {}),
    });
    this.toolDeps = {
      memory: this.memory,
      core: opts.server,
      fetch: opts.fetch ?? ((...args) => globalThis.fetch(...args)),
      settings: this.settings,
      now: this.now,
      ...(opts.timeZone ? { timeZone: opts.timeZone } : {}),
      ...(opts.home ? { home: opts.home } : {}),
      ...(opts.daily ? { daily: opts.daily } : {}),
      ...(opts.automations ? { automations: opts.automations } : {}),
      files: { pick: (o) => this.triageModel(o), chip: (text) => opts.server.notify('orb.chip', { text }) },
    };
    this.registry = this.buildRegistry();
  }

  private buildRegistry(): ToolRegistry {
    const opts = this.opts;
    const emit = (ev: AgentEventMessage) => this.emit(ev);
    return createRegistry(
      this.toolDeps,
      {
        db: this.db,
        broker: this.broker,
        emit,
        keys: opts.keys,
        clients: this.clients,
        interrupts: this.interrupts,
        policy: () => loadPolicy(this.db, opts.home),
        localOnlySources: () => loadLocalOnlySources(this.db),
        policyOf: settingsPolicyOf(this.settings),
        reader: this.screenReader,
        ...(opts.daily ? { jobs: opts.daily.jobs } : {}),
        presence: () => opts.server.request('system.presence', {}).catch(() => null),
        // Explicit: a screen action on an automation's turn is never pre-approved by the brain.
        standing: opts.standing ?? (async () => 'none'),
      },
      {
        disabledTools: disabledBuiltinTools(this.settings),
        extraTools: opts.modules ? listModules(this.db).flatMap((m) => moduleToolSpecs(m, opts.modules!)) : [],
      },
    );
  }

  /** Model for one policy group of the recap triage (`pickTriageModel` over this service's clients and local model). */
  triageModel(o: { localOnly: boolean }): Promise<TriageModel | null> {
    return pickTriageModel(o, {
      db: this.db,
      settings: this.settings,
      clients: this.clients,
      local: this.localView,
      localModelPresent: (id) => this.opts.store()?.find(id) !== undefined,
      now: this.now,
    });
  }

  /**
   * Describes a dropped picture with the owner's `vision` role; `null` without one, when it is online and the picture
   * local-only, past the daily cap, or on any error (the file is then kept by reference only).
   */
  async describeImage(image: { mime: 'image/png' | 'image/jpeg'; data: string }, localOnly: boolean): Promise<string | null> {
    const choice = readRolesConfig(this.settings).vision;
    const info = choice ? modelInfo(choice, readCustomModels(this.settings)) : null;
    if (!info || !visionCapable(info)) return null;
    const online = modelOnline(info, this.settings);
    if ((localOnly && online) || (online && capReached(this.db, this.now()))) return null;
    try {
      const client = await this.clients.get(info);
      const res = await client.complete({
        system: IMAGE_DESCRIPTION_SYSTEM_FR,
        messages: [{ role: 'user', content: [{ type: 'text', text: 'Image déposée :' }, { type: 'image', ...image }] }],
        tools: [],
        signal: AbortSignal.timeout(60_000),
        maxOutputTokens: 300,
      });
      recordUsage(this.db, {
        ts: this.now().getTime(),
        turnId: 'file-drop',
        role: 'vision',
        provider: info.provider,
        model: info.model,
        ...(info.baseUrl ? { baseUrl: info.baseUrl } : {}),
        inputTokens: res.usage.inputTokens,
        outputTokens: res.usage.outputTokens,
      });
      return res.text;
    } catch (e) {
      log.warn('image description failed:', e instanceof Error ? e.name : 'error');
      return null;
    }
  }

  /** « Demander à Ifa » about the owner's zone capture (`screen.ask_image`): one vision call, no tools. */
  askImage(p: AskImageParams): Promise<AskImageResult> {
    return askImage(p, {
      settings: this.settings,
      policyOf: settingsPolicyOf(this.settings),
      client: (info) => this.clients.get(info),
      capReached: () => capReached(this.db, this.now()),
      record: (info, res) =>
        recordUsage(this.db, {
          ts: this.now().getTime(),
          turnId: 'zone-capture',
          role: 'vision',
          provider: info.provider,
          model: info.model,
          ...(info.baseUrl ? { baseUrl: info.baseUrl } : {}),
          inputTokens: res.usage.inputTokens,
          outputTokens: res.usage.outputTokens,
        }),
    });
  }

  /** The owner's sensitive apps for the core's zone capture rules (`screen.sensitive_apps`). */
  sensitiveApps() {
    return sensitiveApps(settingsPolicyOf(this.settings));
  }

  /** Rebuilds the tools (a module or `modules.disabled` changed); a running turn keeps its snapshot. */
  reloadTools(): void {
    this.registry = this.buildRegistry();
  }

  /** Après `brain.init` : modèle local du palier, chargé en arrière-plan s'il est résident. */
  start(): Promise<void> {
    // Closed before the deferred start ran (the database may be closed too): nothing starts.
    if (this.closed) return Promise.resolve();
    this.memory.start();
    return this.rebuildLocal();
  }

  onDone(listener: DoneListener): void {
    this.listeners.push(listener);
  }

  /**
   * Lance un tour et rend son identifiant tout de suite. `state routing` part aussitôt (après la
   * réponse), même si le tour attend la fin du précédent.
   */
  ask(p: AskParams): { turnId: string } {
    if (this.closed) throw new AgentClosedError();
    const turnId = randomUUID();
    // Jamais le texte : seulement sa longueur.
    appendAudit(this.db, { actor: 'user', action: 'agent.ask', payload: { turnId, trigger: p.trigger, length: p.text.length } });
    this.current?.controller.abort();
    // From the first event of the turn (`routing`) to its end, scheduled screen reads wait.
    const owner = isOwnerTrigger(p.trigger);
    if (owner) this.screenReader.ownerTurn(true);
    const controller = new AbortController();
    const previous = this.tail;
    const job = this.opts.daily?.jobs.start('agent_turn', Array.from(p.text.trim()).slice(0, JOB_LABEL_CHARS).join('')) ?? null;
    const turn: RunningTurn = { turnId, controller, settled: Promise.resolve(), suspicious: false, job };
    const announced = new Promise<void>((r) =>
      setImmediate(() => {
        if (!controller.signal.aborted) this.emit({ kind: 'state', turnId, state: 'routing', trigger: p.trigger });
        r();
      }),
    );
    // Après la réponse RPC (`setImmediate`) et après la fin du tour précédent.
    turn.settled = Promise.all([previous, announced])
      .then(() => this.run(turn, p))
      .catch((e: unknown) => log.error('tour de l’agent', e instanceof Error ? e.name : 'erreur'))
      .finally(() => {
        if (owner) this.screenReader.ownerTurn(false);
        job?.end();
        if (this.current === turn) this.current = null;
      });
    this.current = turn;
    this.tail = turn.settled;
    return { turnId };
  }

  /**
   * Runs an automation's turn once no owner turn is in flight; an owner request arriving meanwhile aborts it (the
   * owner always comes first). Nothing reaches the bubble or the speaker: the runner shows the result as a card.
   */
  async runScheduled(o: ScheduledParams): Promise<ScheduledResult> {
    const stopped: ScheduledResult = { status: 'interrupted', text: '', speechUnsafe: false, localOnly: false, waiting: [], conversationId: null };
    while (this.current && !this.closed && !o.signal.aborted) await this.current.settled;
    if (this.closed || o.signal.aborted) return stopped;
    const turnId = randomUUID();
    const controller = new AbortController();
    const onAbort = () => controller.abort();
    o.signal.addEventListener('abort', onAbort, { once: true });
    const job = this.opts.daily?.jobs.start('automation', o.title) ?? null;
    const turn: RunningTurn = { turnId, controller, settled: Promise.resolve(), suspicious: false, job, scheduled: true };
    let done!: () => void;
    turn.settled = new Promise<void>((r) => (done = r));
    this.current = turn;
    // The core learns the turn for its screen sessions only (nothing reaches a window).
    this.opts.server.notify('agent.background', { turnId, active: true });
    this.tail = turn.settled;
    try {
      await this.localChain;
      const ev = o.event ? eventTurn(o.title, o.instruction, o.event) : null;
      const result = await runTurn(
        ev
          ? { turnId, text: ev.text, trigger: 'event', signal: controller.signal, ...(ev.source ? { untrustedSource: ev.source } : {}) }
          : { turnId, text: SCHEDULED_TURN_FR(o.title, o.instruction), trigger: 'schedule', signal: controller.signal, automation: { automationId: o.automationId, runId: o.runId } },
        this.loopDeps(turn),
      );
      // Stopped by an owner turn or `close`, not by the runner's own deadline.
      const interrupted = controller.signal.aborted && !o.signal.aborted;
      return {
        status: interrupted ? 'interrupted' : result.status === 'done' ? 'done' : 'failed',
        text: result.status === 'done' ? result.text : '',
        speechUnsafe: result.speechUnsafe || turn.suspicious,
        localOnly: result.localOnly,
        waiting: result.waiting,
        conversationId: result.conversationId,
      };
    } catch (e) {
      log.warn('automation turn failed:', e instanceof Error ? e.name : 'error');
      return { ...stopped, status: 'failed' };
    } finally {
      this.opts.server.notify('agent.background', { turnId, active: false });
      o.signal.removeEventListener('abort', onAbort);
      job?.end();
      if (this.current === turn) this.current = null;
      done();
    }
  }

  /** Réponse à une demande de confirmation ; `approval` : jeton émis par le cœur au clic. */
  confirm(requestId: string, approved: boolean, approval?: string, via?: 'click' | 'voice'): boolean {
    return this.broker.answer(requestId, approved, approval, via);
  }

  /** The core interrupted a screen session (owner's mouse, Stop): its task stops at once. */
  screenInterrupted(sessionId: string): void {
    this.interrupts.notify(sessionId);
  }

  cancel(turnId: string): void {
    if (this.current?.turnId === turnId) this.current.controller.abort();
  }

  /** Annule l'action d'un appel (une seule fois, 10 min au plus) ; faux si inconnu, expiré ou en échec. */
  async undo(callId: string): Promise<boolean> {
    const run = this.undoStore.take(callId);
    let ok = false;
    if (run) {
      try {
        await run(AbortSignal.timeout(UNDO_TIMEOUT_MS));
        ok = true;
      } catch (e) {
        log.warn('annulation impossible :', e instanceof Error ? e.name : 'erreur');
      }
    }
    if (run) appendAudit(this.db, { actor: 'user', action: 'agent.undo', payload: { callId, ok } });
    return ok;
  }

  /** Un réglage vient de changer (`settings.set`). */
  settingChanged(key: string): void {
    if (CLIENT_KEYS.has(key)) this.clients.invalidate();
    if (isLocalKey(key)) void this.rebuildLocal();
    if (key.startsWith('memory.') || key.startsWith('activity.')) this.memory.kick('settings');
    // The per-source policy (`privacy.sources`) and its legacy list: stored items of a now-local source become local-only.
    if (key === 'privacy.local_only_sources' || key === 'privacy.sources') this.memory.policyChanged();
    if (key === 'modules.disabled') this.reloadTools();
  }

  /** Une clé a changé (`secrets.changed`) : les clients sont reconstruits au prochain appel. */
  secretChanged(): void {
    this.clients.invalidate();
  }

  /** Bibliothèque locale changée (installation, suppression) : modèle local reconstruit si besoin. */
  localModelsChanged(): void {
    void this.rebuildLocal()
      .catch(() => {})
      .then(() => this.memory.kick('local_ready'));
  }

  /** Avant la suppression d'un modèle local : ses instances sont retirées (processus arrêtés). */
  async releaseLocal(id: string): Promise<void> {
    const role = this.roleLocals.get(id);
    this.roleLocals.delete(id);
    if (role) await retire(role).catch(() => {});
    if (this.local?.modelId === id) {
      const local = this.local;
      this.local = null;
      this.localKey = null;
      await retire(local).catch(() => {});
    }
  }

  /** État des modèles (`models.status`). */
  async status(): Promise<ModelsStatus> {
    const { sel, prefs } = await this.ensureSelection();
    const settings = this.settings;
    const roles = readRolesConfig(settings);
    const custom = readCustomModels(settings);
    const present = new Map<KeyRef, boolean>();
    for (const slot of ['general', 'complex', 'vision'] as const) {
      const choice = roles[slot];
      const info = choice ? modelInfo(choice, custom) : null;
      const ref = info ? keyRefOf(info) : null;
      if (!info || ref === null || present.has(ref)) continue;
      try {
        await resolveApiKey(info, this.opts.keys);
        present.set(ref, true);
      } catch {
        present.set(ref, false);
      }
    }
    const localModelPresent = (id: string) => this.opts.store()?.find(id) !== undefined;
    const { roles: usable } = usableRoles(
      {
        local: this.local,
        roles,
        custom,
        keyPresent: (ref) => present.get(ref) ?? false,
        online: (info) => modelOnline(info, settings),
        localModelPresent,
        capReached: capReached(this.db, this.now()),
        classify: () => Promise.reject(new Error('non utilisé')),
      },
      { offlineOnly: false },
    );
    const slot = (role: 'general' | 'complex' | 'vision') => {
      const choice = roles[role];
      const info = choice ? modelInfo(choice, custom) : null;
      const ref = info ? keyRefOf(info) : null;
      const resolved = resolveRole(role, usable, custom);
      let effectiveRole: Role | null = resolved.choice ? resolved.role : null;
      if (!effectiveRole && resolved.role === 'local_simple' && localReady(this.local)) effectiveRole = 'local_simple';
      return {
        configured: info !== null,
        provider: choice?.provider ?? null,
        model: choice?.model ?? null,
        keyPresent: info === null ? false : ref === null ? true : (present.get(ref) ?? false),
        online: info ? modelOnline(info, settings) : false,
        effectiveRole,
      };
    };
    return {
      local: {
        tier: sel.tier,
        detectedTier: sel.detectedTier,
        residency: sel.residency,
        modelId: this.local?.modelId ?? null,
        state: this.local?.state() ?? (prefs.enabled ? 'absent' : 'disabled'),
        reason: sel.reason,
        suggestedTier: suggestedTierFor(sel.tier, prefs.suggestedTier),
      },
      roles: { general: slot('general'), complex: slot('complex'), vision: slot('vision') },
      preset: readPreset(settings),
    };
  }

  /** Which model each role would use, for the log at start: kinds and states only, never a key. */
  async logModels(): Promise<void> {
    try {
      const s = await this.status();
      const role = (name: 'general' | 'complex' | 'vision') => {
        const r = s.roles[name];
        if (!r.configured) return `${name}: none`;
        const kind = r.online ? 'cloud' : 'local';
        return `${name}: ${kind}${r.keyPresent ? '' : ' (key missing)'} -> ${r.effectiveRole ?? 'unusable'}`;
      };
      log.info(`models: local ${s.local.state}${s.local.modelId ? '' : ' (no local model)'}; ${role('general')}; ${role('complex')}; ${role('vision')}`);
    } catch (e) {
      log.warn('models: status unavailable:', e instanceof Error ? e.name : 'error');
    }
  }

  /** Arrêt : tour en cours annulé, modèles locaux déchargés. */
  async close(): Promise<void> {
    this.closed = true;
    this.current?.controller.abort();
    await this.tail;
    await this.memory.stop();
    await this.localChain;
    const embedder = this.embedderInstance?.embedder;
    this.embedderInstance = null;
    await embedder?.unload().catch(() => {});
    const locals = [this.local, ...this.roleLocals.values()];
    this.local = null;
    this.roleLocals.clear();
    for (const l of locals) if (l) await retire(l).catch(() => {});
  }

  // --- interne --------------------------------------------------------------------------

  private emit(ev: AgentEventMessage): void {
    // An automation's turn, also from the screen tools and the broker (registry-wide emit): feed only, never the
    // bubble or the speaker.
    if (this.current?.scheduled && ev.turnId === this.current.turnId) return this.track(ev);
    this.opts.server.notify('agent.event', ev);
    this.track(ev);
    if (ev.kind === 'error') log.info(`agent turn error: ${ev.code}`);
    if (ev.kind === 'route') log.info(`agent turn model: ${ev.role} (${ev.online ? 'cloud' : 'local'})`);
    // An error is spoken whenever the answer would be; a cancellation never is.
    if (ev.kind === 'error' && ev.code !== 'cancelled' && this.replyChannels().speak) {
      speakAloud(this.opts.server, speakTemplate(AGENT_VOICE_ERRORS_FR[ev.code]).text);
    }
  }

  /** The panel: a turn waiting for a click shows as waiting; every finished tool call joins the action feed. */
  private track(ev: AgentEventMessage): void {
    const daily = this.opts.daily;
    if (!daily) return;
    if (ev.kind === 'tool' && ev.status !== 'running') {
      daily.feed.record({ at: this.now().getTime(), tool: ev.tool, summary: ev.summary ?? '', status: ev.status });
    }
    const job = this.current?.turnId === ev.turnId ? this.current.job : null;
    if (ev.kind === 'confirm') job?.update('waiting');
    if (ev.kind === 'confirm_closed') job?.update('running');
  }

  private async run(turn: RunningTurn, p: AskParams): Promise<void> {
    this.memoryHook((m) => m.turnStarted(turn.turnId));
    let captured: CapturedTurn | null = null;
    try {
      captured = await this.runTurn(turn, p);
    } finally {
      this.memoryHook((m) => m.turnEnded(captured));
    }
  }

  /** Memory must never break a turn. */
  private memoryHook(call: (m: MemoryHooks) => void): void {
    try {
      call(this.opts.memory ?? this.memory.worker);
    } catch (e) {
      log.warn('memory hook:', e instanceof Error ? e.name : 'error');
    }
  }

  /** Runs the turn; the finished turn for memory, `null` if it was cancelled or failed. */
  private async runTurn(turn: RunningTurn, p: AskParams): Promise<CapturedTurn | null> {
    const { turnId, controller } = turn;
    const signal = controller.signal;
    if (signal.aborted) {
      this.emit({ kind: 'error', turnId, code: 'cancelled', message: AGENT_ERRORS_FR.cancelled });
      return null;
    }
    let result: TurnResult;
    log.info(`agent turn start (${p.trigger}, ${p.text.length} chars)`);
    try {
      // Premier tour après le démarrage : le modèle local du palier est d'abord construit.
      await this.localChain;
      result = await runTurn(
        {
          turnId,
          text: p.text,
          trigger: p.trigger,
          ...(p.conversationId !== undefined ? { conversationId: p.conversationId } : {}),
          ...(p.untrustedSource !== undefined ? { untrustedSource: p.untrustedSource } : {}),
          ...(p.localOnly ? { localOnly: true } : {}),
          signal,
        },
        this.loopDeps(turn),
      );
    } catch (e) {
      // Base en échec avant la boucle (ouverture de la conversation…) : jamais le message.
      // Le contrôleur du tour n'est plus référencé : son écouteur d'annulation part avec lui.
      log.warn('tour de l’agent en échec :', e instanceof Error ? e.name : 'erreur');
      this.emit({ kind: 'error', turnId, code: 'internal', message: AGENT_ERRORS_FR.internal });
      return null;
    }
    log.info(`agent turn end: ${result.status} (reply ${result.text.length} chars)`);
    if (result.status !== 'done') return null;
    const { show, speak } = this.replyChannels();
    this.emit({ kind: 'done', turnId, text: result.text, conversationId: result.conversationId, show, speak });
    // Whatever the trigger: a typed request is spoken too when voice replies are on. A reply
    // drawn from external content (this turn or earlier in the conversation) is shown, never read aloud.
    const speechUnsafe = result.speechUnsafe || turn.suspicious;
    if (speak) {
      const spoken = speakable({ text: result.text, speechUnsafe, toolNames: this.registry.names() });
      speakAloud(this.opts.server, spoken.text);
    }
    for (const listener of this.listeners) {
      try {
        listener(turnId, result.text, p.trigger, speechUnsafe);
      } catch (e) {
        log.warn('écouteur de fin de tour :', e instanceof Error ? e.name : 'erreur');
      }
    }
    return {
      turnId,
      conversationId: result.conversationId,
      trigger: p.trigger,
      userText: p.text,
      reply: result.text,
      tools: result.tools,
      flags: result.flags,
      startedAt: result.startedAt,
      endedAt: this.now().getTime(),
      messageRange: result.messageRange,
    };
  }

  /** Réglages `agent.reply_text` et `agent.reply_voice` (défaut vrai) ; jamais les deux coupés. */
  private replyChannels(): { show: boolean; speak: boolean } {
    const speak = this.settings.get('agent.reply_voice') !== false;
    const show = this.settings.get('agent.reply_text') !== false || !speak;
    return { show, speak };
  }

  private loopDeps(turn: RunningTurn): LoopDeps {
    const { turnId } = turn;
    // `state routing` est déjà parti à la demande : celui de la boucle n'est pas répété.
    let routingAnnounced = true;
    const emit = (ev: AgentEventMessage) => {
      if (ev.turnId === turnId && ev.kind === 'warning' && ev.code === 'suspicious_content') turn.suspicious = true;
      // An automation's turn: its tool calls join the panel's feed; nothing goes to the bubble or the speaker.
      if (turn.scheduled) {
        this.track(ev);
        return;
      }
      if (routingAnnounced && ev.turnId === turnId && ev.kind === 'state' && ev.state === 'routing') {
        routingAnnounced = false;
        return;
      }
      this.emit(ev);
    };
    const classify =
      this.opts.classify ??
      ((text: string, s: AbortSignal) =>
        this.local instanceof LocalLlama
          ? classifyLocal(text, this.local, { signal: s })
          : Promise.reject(new ModelError('provider', 'aucun classifieur')));
    return {
      db: this.db,
      registry: this.registry,
      // Legba reçoit l'annulation du tour par la boucle (refus immédiat) ; les outils passent par
      // le registre et sont attendus jusqu'au bout.
      core: this.opts.server,
      broker: this.broker,
      emit,
      keys: this.opts.keys,
      clients: this.clients,
      local: this.localView,
      undo: this.undoStore,
      classify,
      localModelPresent: (id) => this.opts.store()?.find(id) !== undefined,
      settings: this.settings,
      now: this.now,
      autoRecall: (text, target) => this.memory.autoRecall(text, target),
      ...(this.opts.timeZone ? { timeZone: this.opts.timeZone } : {}),
      ...(this.opts.home ? { home: this.opts.home } : {}),
      ...(this.opts.standing ? { standing: this.opts.standing } : {}),
    };
  }

  /**
   * Where memory work finds a model: offline, the tier's local model or a role served offline (local library,
   * Ollama on loopback); online, the `general` role (else `complex`) with its key, under the daily cap.
   */
  private memoryEnv(): MemoryModelEnv {
    const settings = this.settings;
    const roleInfos = () => {
      const roles = readRolesConfig(settings);
      const custom = readCustomModels(settings);
      return (['general', 'complex'] as const).flatMap((slot) => {
        const choice = roles[slot];
        const info = choice ? modelInfo(choice, custom) : null;
        return info ? [info] : [];
      });
    };
    return {
      get mode() {
        return readMemorySettings(settings).extractionMode;
      },
      offline: () => {
        if (localReady(this.local)) return this.localView;
        for (const info of roleInfos()) {
          if (modelOnline(info, settings)) continue;
          if (info.provider === 'local') {
            const client = this.localFor(info.model);
            if (client) return client;
            continue;
          }
          // Ollama or an endpoint on loopback: nothing leaves the machine.
          return {
            kind: 'cloud',
            provider: info.provider,
            modelId: info.model,
            online: false,
            complete: async (req) => (await this.clients.get(info)).complete(req),
          };
        }
        return null;
      },
      online: async () => {
        if (capReached(this.db, this.now())) return null;
        for (const info of roleInfos()) {
          if (!modelOnline(info, settings)) continue;
          try {
            await resolveApiKey(info, this.opts.keys);
            return await this.clients.get(info);
          } catch {
            // No key (or a bad one): the next role.
          }
        }
        return null;
      },
    };
  }

  /** Power for the memory worker: battery read from the core at each pass, the owner's resource profile. */
  private async power(): Promise<{ onBattery: boolean; profile: 'auto' | 'reactive' | 'ultralight' }> {
    try {
      this.onBattery = (await this.opts.server.request('hardware.probe', {}, { timeoutMs: 5_000 })).onBattery;
    } catch {
      this.onBattery = this.selection?.hardware.onBattery ?? this.onBattery;
    }
    return { onBattery: this.onBattery, profile: readLocalPrefs(this.settings).profile };
  }

  /**
   * The embedding model of this installation (from the detected tier, or the owner's choice), built once the
   * hardware is known; `null` without a models folder. A changed choice unloads the previous one.
   */
  private embedder(): Embedder | null {
    const selection = this.selection;
    if (!selection || !this.opts.modelsDir || this.closed) return null;
    let entry;
    try {
      entry = selectEmbeddingModel(selection.sel.detectedTier, readMemorySettings(this.settings).embeddingModel);
    } catch {
      return null;
    }
    if (this.embedderInstance?.key === entry.id) return this.embedderInstance.embedder;
    const previous = this.embedderInstance?.embedder;
    if (previous) void previous.unload().catch(() => {});
    const embedder = new LocalEmbedder({ modelsDir: this.opts.modelsDir, entry, hardware: selection.hardware, onBattery: () => this.onBattery });
    this.embedderInstance = { key: entry.id, embedder };
    return embedder;
  }

  private async ensureSelection(): Promise<NonNullable<AgentService['selection']>> {
    if (!this.selection) await this.rebuildLocal();
    if (!this.selection) throw new Error('matériel inconnu');
    return this.selection;
  }

  /**
   * Modèle de la bibliothèque qui tient un rôle, vu par les tours : délègue à l'instance du
   * moment (`local_simple` s'il s'agit du même, sinon une instance chargée à la demande).
   */
  private localFor(id: string): ModelClient | null {
    if (!this.roleInstance(id)) return null;
    return {
      kind: 'local',
      provider: 'local',
      modelId: id,
      online: false,
      complete: (req) => this.roleInstance(id)?.complete(req) ?? Promise.reject(new ModelError('provider', 'modèle local absent')),
    };
  }

  private roleInstance(id: string): ServiceLocalModel | null {
    if (this.local?.modelId === id) return this.local;
    const cached = this.roleLocals.get(id);
    if (cached) return cached;
    const installed = this.opts.store()?.find(id);
    const selection = this.selection;
    if (!installed || !selection || !this.opts.modelsDir || this.closed) return null;
    const client = this.createLocal({
      modelsDir: this.opts.modelsDir,
      model: { id: installed.id, file: installed.file },
      tier: selection.sel.tier,
      hardware: selection.hardware,
      residency: 'on_demand',
      enabled: true,
    });
    this.roleLocals.set(id, client);
    return client;
  }

  private createLocal(o: LocalLlamaOptions): ServiceLocalModel {
    return this.opts.createLocal ? this.opts.createLocal(o) : new LocalLlama(o);
  }

  /** Palier et modèle local d'après le matériel et les réglages, une reconstruction à la fois. */
  private rebuildLocal(): Promise<void> {
    const next = this.localChain.then(async () => {
      if (this.closed) return;
      let hardware: HardwareInfo;
      try {
        hardware = await this.opts.hardware();
      } catch (e) {
        log.warn('matériel inconnu, modèle local non chargé :', e instanceof Error ? e.name : 'erreur');
        return;
      }
      const prefs = readLocalPrefs(this.settings);
      const sel = selectTier(hardware, prefs);
      this.selection = { sel, prefs, hardware };
      const store = this.opts.store();
      const ref = store && this.opts.modelsDir ? store.localSimple(sel.tier, prefs.modelId) : null;
      const key = JSON.stringify([ref, sel.tier, sel.residency, prefs.enabled]);
      if (key === this.localKey && this.local) {
        this.loadIfResident(sel);
        return;
      }
      this.localKey = key;
      const previous = [this.local, ...this.roleLocals.values()];
      this.roleLocals.clear();
      this.local =
        ref && this.opts.modelsDir
          ? this.createLocal({
              modelsDir: this.opts.modelsDir,
              model: ref,
              tier: sel.tier,
              hardware,
              residency: sel.residency,
              enabled: prefs.enabled,
            })
          : null;
      for (const old of previous) if (old && old !== this.local) void retire(old).catch(() => {});
      this.loadIfResident(sel);
    });
    this.localChain = next.catch(() => {});
    return next;
  }

  /** Résident : chargé tout de suite, en arrière-plan (fichier présent seulement, jamais de téléchargement). */
  private loadIfResident(sel: TierSelection): void {
    const local = this.local;
    if (!local || sel.residency !== 'resident' || local.state() !== 'ready') return;
    void local.load?.().catch((e: unknown) => log.warn('chargement du modèle local :', e instanceof Error ? e.name : 'erreur'));
  }
}
