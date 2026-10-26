import { randomUUID } from 'node:crypto';
import type { AgentEvent, AgentEventMessage } from '@ifa/protocol';
import { cleanText } from '../daily/repo.js';
import type { Db } from '../db/open.js';
import { auditResult, type ResultStatus } from '../legba/audit.js';
import type { ConfirmBroker } from '../legba/confirm.js';
import { gate, type StandingGrant } from '../legba/gate.js';
import { OWNER_ONLY_TOOLS, loadPolicy } from '../legba/policy.js';
import { USER_TRIGGERS } from '../legba/screen.js';
import { detectSuspicious, reportSuspicious } from '../legba/suspicious.js';
import { sourcePolicy } from '../legba/sources.js';
import { TurnTaint, loadLocalOnlySources, type TaintFlags } from '../legba/untrusted.js';
import { log } from '../log.js';
import type { AutoRecallBlock, AutoRecallTarget } from '../memory/autoRecall.js';
import { modelInfo, readCustomModels, resolveApiKey, type KeySource } from '../models/custom.js';
import { classify as classifyLocal, type Route } from '../models/local/classifier.js';
import { LocalLlama } from '../models/local/llama.js';
import { readRolesConfig, resolveRole } from '../models/roles.js';
import {
  hasImage,
  ModelError,
  type ChatMessage,
  type CompleteResult,
  type ModelClient,
  type ModelInfo,
  type ModelProvider,
  type Role,
  type RoleChoice,
  type ToolCall,
  type ToolDef,
} from '../models/types.js';
import { recordUsage, capReached } from '../models/usage.js';
import { renderToolOutput, settingsFromDb, toolErrorOf, type AnyToolSpec, type ToolRegistry } from '../tools/registry.js';
import { DEFAULT_TOOL_TIMEOUT_MS, ToolError, UNTRUSTED_OUTPUT, type AutomationRun, type SettingsReader } from '../tools/types.js';
import { appendMessage, openConversation, recordRecalls, type StoredMessage, type Trigger } from './conversation.js';
import {
  AGENT_ERRORS_FR,
  AGENT_SYSTEM_PROMPT_FR,
  ESCALATE_REASON_DESCRIPTION_FR,
  ESCALATE_TOOL_DESCRIPTION_FR,
  TOOL_REFUSALS_FR,
  userMessageFr,
} from './prompts.fr.js';
import {
  ModelClients,
  RouteError,
  keyRefOf,
  localReady,
  modelOnline,
  nextInChain,
  route,
  usableRoles,
  type KeyRef,
  type LocalModel,
  type RouteEnv,
  type RouteReason,
} from './router.js';

/** Appels de modèle au plus par tour. */
export const MAX_STEPS_CLOUD = 8;
export const MAX_STEPS_LOCAL = 4;
/** Délai d'un appel de modèle. */
export const MODEL_TIMEOUT_CLOUD_MS = 60_000;
export const MODEL_TIMEOUT_LOCAL_MS = 30_000;
export const MAX_OUTPUT_TOKENS = 1_024;
/** Appels d'outils exécutés au plus par réponse du modèle ; les suivants sont refusés. */
export const MAX_TOOL_CALLS_PER_STEP = 5;
/** Une action annulable le reste 10 min, comme le jeton d'annulation du cœur. */
export const UNDO_WINDOW_MS = 10 * 60_000;
/** Pseudo-outil du modèle local : la demande passe au modèle du rôle `general`. */
export const ESCALATE_TOOL = 'escalate';

const ESCALATE_DEF: ToolDef = {
  name: ESCALATE_TOOL,
  description: ESCALATE_TOOL_DESCRIPTION_FR,
  parameters: {
    type: 'object',
    properties: { reason: { type: 'string', maxLength: 200, description: ESCALATE_REASON_DESCRIPTION_FR } },
    required: ['reason'],
  },
};

/** At most `max` UTF-16 units (the protocol's `.max`), never half a surrogate pair. */
function clip(s: string, max: number): string {
  if (s.length <= max) return s;
  const high = s.charCodeAt(max - 1);
  return s.slice(0, high >= 0xd800 && high <= 0xdbff ? max - 1 : max);
}

/**
 * Actions annulables (`agent.undo`), en mémoire seulement (perdues à la relance du cerveau),
 * 10 min au plus. Aucune minuterie : les entrées expirées sont retirées à chaque accès.
 */
export class UndoStore {
  private readonly entries = new Map<string, { expiresAt: number; run: (signal: AbortSignal) => Promise<void> }>();

  constructor(private readonly now: () => number = Date.now) {}

  remember(callId: string, run: (signal: AbortSignal) => Promise<void>): void {
    this.prune();
    this.entries.set(callId, { expiresAt: this.now() + UNDO_WINDOW_MS, run });
  }

  /** Annulation d'un appel (une seule fois) ; `null` si inconnu ou expiré. */
  take(callId: string): ((signal: AbortSignal) => Promise<void>) | null {
    this.prune();
    const entry = this.entries.get(callId);
    if (!entry) return null;
    this.entries.delete(callId);
    return entry.run;
  }

  private prune(): void {
    const now = this.now();
    for (const [id, entry] of this.entries) if (entry.expiresAt <= now) this.entries.delete(id);
  }
}

export interface Turn {
  turnId: string;
  text: string;
  trigger: Trigger;
  /** Conversation à reprendre ; sans identifiant, la plus récente (si encore ouverte). */
  conversationId?: string;
  signal: AbortSignal;
  /** Image jointe (à partir de l'étape 4) : rôle `vision`. */
  needsVision?: boolean;
  /** The text carries external data from this source (an event automation's event): the turn starts tainted. */
  untrustedSource?: string;
  /** The text carries local-only data (a memory element from a « local » source): no online model, no egress. */
  localOnly?: boolean;
  /** An automation's run (`schedule` turns): its screen sessions ask the core for its standing grant. */
  automation?: AutomationRun;
}

export type TurnStatus = 'done' | 'cancelled' | 'step_limit' | 'error';

export interface TurnResult {
  text: string;
  status: TurnStatus;
  conversationId: string;
  /** External content not cleared for speech entered the conversation (history included). */
  speechUnsafe: boolean;
  /** Content of a local-only source entered the conversation (`TurnTaint.localOnly`). */
  localOnly: boolean;
  /** Actions an automation's turn left for the owner (`owner_absent`): tool and its summary. */
  waiting: { tool: string; summary: string }[];
  /** Tool calls that got past input validation, with their bubble summary (never their output). */
  tools: { name: string; summary: string; status: 'ok' | 'error' | 'denied' | 'refused' }[];
  /** The turn's flags when it ended. */
  flags: TaintFlags;
  /** Ids of the messages `persist` wrote; `null` if none. */
  messageRange: { first: number; last: number } | null;
  startedAt: number;
}

export interface LoopDeps {
  db: Db;
  registry: ToolRegistry;
  core: Parameters<typeof gate>[1]['core'];
  broker: ConfirmBroker;
  emit: (ev: AgentEventMessage) => void;
  /** Clés (`SecretStore`). */
  keys: KeySource;
  clients: ModelClients;
  /** Modèle local par palier (`LocalLlama`) ; `null` : aucun. */
  local: LocalModel | null;
  undo: UndoStore;
  /** Classifieur (défaut : `classify` sur le modèle local). */
  classify?: (text: string, signal: AbortSignal) => Promise<Route>;
  /** Modèle de la bibliothèque locale présent (rôle tenu par `provider: 'local'`). */
  localModelPresent?: (id: string) => boolean;
  /** Défaut : réglages de la base, relus à chaque tour. */
  settings?: SettingsReader;
  now?: () => Date;
  timeZone?: string;
  /** Dossier personnel des chemins interdits de Legba ; défaut `os.homedir()`. */
  home?: string;
  /** Délais des appels de modèle (tests). */
  modelTimeoutMs?: { cloud: number; local: number };
  /** Standing send grants of the core (step 5), asked on an automation's turn only. */
  standing?: StandingGrant;
  /** Memories for the user message, by target kind (`MemoryService.autoRecall`); absent: none. */
  autoRecall?: (text: string, target: AutoRecallTarget) => Promise<AutoRecallBlock | null>;
}

interface Active {
  role: Role;
  client: ModelClient;
  info: ModelInfo | null;
}

/** Erreur terminale du tour, avec son code d'événement. */
class TurnError extends Error {
  constructor(
    readonly code: Extract<AgentEvent, { kind: 'error' }>['code'],
    message: string,
  ) {
    super(message);
  }
}

const RETRYABLE = new Set(['bad_key', 'offline', 'rate_limited']);

const sameModel = (a: ModelInfo | null, b: ModelInfo | null) =>
  !!a && !!b && a.provider === b.provider && a.model === b.model && (a.baseUrl ?? '') === (b.baseUrl ?? '');

const objectArgs = (args: unknown): Record<string, unknown> =>
  typeof args === 'object' && args !== null && !Array.isArray(args) ? (args as Record<string, unknown>) : {};

/**
 * Un tour de l'agent : route, appels du modèle, outils un par un sous le contrôle de Legba,
 * jusqu'à la réponse finale. Événements `agent.event` par `deps.emit` (l'événement `done`, qui
 * porte les canaux de réponse, est émis par le service). Les messages du tour sont enregistrés
 * dans la conversation, avec les drapeaux du tour.
 */
export async function runTurn(turn: Turn, deps: LoopDeps): Promise<TurnResult> {
  const { db } = deps;
  const { signal } = turn;
  const now = deps.now ?? (() => new Date());
  const settings = deps.settings ?? settingsFromDb(db);
  const emit = (ev: AgentEvent) => deps.emit({ ...ev, turnId: turn.turnId } as AgentEventMessage);
  const timeouts = deps.modelTimeoutMs ?? { cloud: MODEL_TIMEOUT_CLOUD_MS, local: MODEL_TIMEOUT_LOCAL_MS };
  // An image anywhere in the messages forces the vision role, whatever the turn declared.
  const needsVision = () => (turn.needsVision ?? false) || hasImage(messages);
  const startedAt = now().getTime();
  const toolLog: TurnResult['tools'] = [];
  let result: TurnResult | undefined;

  // Annulé : les confirmations du tour sont fermées tout de suite (refus).
  const onAbort = () => deps.broker.cancelTurn(turn.turnId);
  signal.addEventListener('abort', onAbort, { once: true });

  emit({ kind: 'state', state: 'routing' });
  const conv = openConversation(db, {
    ...(turn.conversationId !== undefined ? { conversationId: turn.conversationId } : {}),
    trigger: turn.trigger,
    now: now().getTime(),
  });
  // Contamination et données locales du reste de la conversation : reprises par ce tour.
  const taint = TurnTaint.fromHistory(conv.history, loadLocalOnlySources(db));
  if (turn.untrustedSource !== undefined) taint.absorb({ output: 'untrusted', source: turn.untrustedSource });
  if (turn.localOnly) taint.markLocalOnly();
  const history = conv.history.map((s) => s.message);
  const timeZone = deps.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
  const baseUserContent = userMessageFr(turn.text, now(), timeZone);
  const userMessage: Extract<ChatMessage, { role: 'user' }> = { role: 'user', content: baseUserContent };
  /** Auto-recall blocks, computed at most once per target kind (key: online). */
  const recalled = new Map<boolean, AutoRecallBlock | null>();
  /** Memories in the user message as sent last: recorded with it so a forget can strip them. */
  let userRecall: AutoRecallBlock['items'] = [];

  const custom = readCustomModels(settings);

  /** Messages du tour, enregistrés à la fin avec les drapeaux du moment où chacun est apparu. */
  let produced: StoredMessage[] = [];
  let messages: ChatMessage[] = [];
  const push = (message: ChatMessage) => {
    messages.push(message);
    produced.push({
      message,
      ts: now().getTime(),
      tainted: taint.tainted,
      localOnly: taint.localOnly,
      speechUnsafe: taint.speechUnsafe,
    });
  };
  const restartFromUser = () => {
    messages = [...history];
    produced = [];
    push(userMessage);
  };
  restartFromUser();

  let env: RouteEnv;
  let steps = 0;
  let invalidStreak = 0;
  let escalated = false;
  let sideEffectsRan = false;
  const waiting: TurnResult['waiting'] = [];
  // The owner's own words: only a turn the owner asked for in words carries them (never an automation, an event, a
  // tap or a hotkey: those replay stored text).
  const ownerText = USER_TRIGGERS.has(turn.trigger) ? turn.text : undefined;

  try {
    env = await routeEnv();
    let active = await select(await route({ localOnly: taint.localOnly, needsVision: needsVision() }, env));

    for (;;) {
      if (signal.aborted) return cancelled();
      // Une donnée réservée au local est entrée dans le tour : plus aucun modèle en ligne.
      if (taint.localOnly && active.client.online) {
        active = await select(await route({ localOnly: true, needsVision: needsVision() }, env));
      }
      const isLocal = active.client.kind === 'local';
      if (steps >= (isLocal ? MAX_STEPS_LOCAL : MAX_STEPS_CLOUD)) {
        throw new TurnError('step_limit', AGENT_ERRORS_FR.step_limit);
      }
      await withRecall(active.client.online);
      const escalateTo = isLocal && !escalated ? escalationTarget() : null;
      const tools = deps.registry.toJsonSchemas();
      if (escalateTo) tools.push(ESCALATE_DEF);

      emit({ kind: 'state', state: 'thinking' });
      let res: CompleteResult;
      try {
        res = await callModel(active.client, messages, tools, isLocal ? timeouts.local : timeouts.cloud);
      } catch (e) {
        if (signal.aborted) return cancelled();
        active = await fallbackAfter(active.role, active.info, active.client.online, e);
        continue;
      }
      steps++;
      recordModelUsage(active, res);

      if (escalateTo && res.toolCalls.some((c) => c.name === ESCALATE_TOOL)) {
        active = await escalate(escalateTo);
        continue;
      }
      if (isLocal) {
        invalidStreak = isInvalidResponse(res) ? invalidStreak + 1 : 0;
        if (escalateTo && invalidStreak >= 2) {
          active = await escalate(escalateTo);
          continue;
        }
      }

      if (res.toolCalls.length === 0) {
        push({ role: 'assistant', content: res.text });
        // Le modèle local n'envoie son texte qu'une fois la réponse retenue.
        if (isLocal && res.text) emit({ kind: 'text', delta: res.text });
        return finishWith('done', res.text);
      }

      // Arguments illisibles ramenés à `{}` dans l'historique : jamais exécutés, jamais renvoyés tels quels.
      const calls: ToolCall[] = res.toolCalls.map((c) => ({ id: c.id, name: c.name, args: objectArgs(c.args) }));
      push({ role: 'assistant', content: res.text, toolCalls: calls });
      emit({ kind: 'state', state: 'acting' });
      for (const [index, call] of res.toolCalls.entries()) {
        // Annulé : les appels restants ne sont pas exécutés, mais reçoivent un résultat.
        // Au-delà du nombre permis par réponse, même chose (refus enregistré au journal).
        const content = signal.aborted
          ? renderToolOutput({ output: 'trusted' }, { error: 'cancelled', message: AGENT_ERRORS_FR.cancelled })
          : index >= MAX_TOOL_CALLS_PER_STEP
            ? refuseExtraCall()
            : await runToolCall(call);
        push({ role: 'tool', callId: call.id, name: call.name, content });
      }
    }
  } catch (e) {
    return fail(e);
  } finally {
    signal.removeEventListener('abort', onAbort);
    const range = persist();
    if (result) result.messageRange = range;
  }

  function finishWith(status: TurnStatus, text: string): TurnResult {
    result = {
      status,
      text,
      conversationId: conv.id,
      speechUnsafe: taint.speechUnsafe,
      localOnly: taint.localOnly,
      waiting,
      tools: toolLog,
      flags: { tainted: taint.tainted, localOnly: taint.localOnly },
      messageRange: null,
      startedAt,
    };
    return result;
  }

  function cancelled(): TurnResult {
    emit({ kind: 'error', code: 'cancelled', message: AGENT_ERRORS_FR.cancelled });
    return finishWith('cancelled', '');
  }

  function fail(e: unknown): TurnResult {
    if (signal.aborted) return cancelled();
    let err: TurnError;
    if (e instanceof TurnError) err = e;
    else if (e instanceof RouteError) err = new TurnError(e.code, e.message);
    else if (e instanceof ModelError && e.code === 'bad_key') err = new TurnError('bad_key', AGENT_ERRORS_FR.bad_key);
    else {
      // Jamais le message (il peut venir du fournisseur) : seulement le type d'erreur.
      log.warn('tour de l’agent :', e instanceof ModelError ? `ModelError ${e.code}` : e instanceof Error ? e.name : 'erreur');
      err = new TurnError('internal', AGENT_ERRORS_FR.internal);
    }
    emit({ kind: 'error', code: err.code, message: err.message });
    return finishWith(err.code === 'step_limit' ? 'step_limit' : 'error', err.message);
  }

  /** Le modèle local passe la main au rôle `general` : le tour repart de zéro, une seule fois. */
  async function escalate(target: ModelInfo): Promise<Active> {
    escalated = true;
    steps = 0;
    invalidStreak = 0;
    // Sauf si une action a déjà eu lieu : le modèle suivant doit la connaître (pas de double exécution).
    if (!sideEffectsRan) restartFromUser();
    try {
      const client = await deps.clients.get(target);
      announce('general', client, 'fallback');
      return { role: 'general', client, info: target };
    } catch (e) {
      return fallbackAfter('general', target, true, e);
    }
  }

  // --- fonctions du tour (accès à l'état ci-dessus) ---------------------------------------

  /**
   * The user message carries the memories for the model about to be called. Tainted items are never in a block,
   * local-only ones never in a block for an online model; a local-only one makes the whole turn local-only, like
   * any local-only tool output (no egress tool, no escalation, local-only messages and captures).
   */
  async function withRecall(online: boolean): Promise<void> {
    if (!deps.autoRecall) return;
    if (!recalled.has(online)) {
      let block: AutoRecallBlock | null = null;
      try {
        block = await deps.autoRecall(turn.text, { online, turnId: turn.turnId, toolNames: deps.registry.names() });
      } catch (e) {
        log.warn('memory.auto_recall.failed', { error: e instanceof Error ? e.name : 'unknown' });
      }
      // Defence in depth: whatever the provider returns, nothing local-only reaches an online model.
      recalled.set(online, block && online && block.localOnly ? null : block);
    }
    const block = recalled.get(online) ?? null;
    if (block?.localOnly && !taint.localOnly) {
      taint.absorbFlags({ localOnly: true });
      // The user message was stored before the block joined it: it now holds local-only data.
      const at = produced.findIndex((p) => p.message === userMessage);
      if (at >= 0) produced[at] = { ...produced[at]!, localOnly: true };
    }
    userMessage.content = block ? `${block.text}\n\n${baseUserContent}` : baseUserContent;
    userRecall = block?.items ?? [];
  }

  /** Présence des clés des rôles configurés : seules celles-là sont demandées au cœur. */
  async function routeEnv(): Promise<RouteEnv> {
    const roles = readRolesConfig(settings);
    const present = new Map<KeyRef, boolean>();
    const slots = needsVision() ? (['general', 'complex', 'vision'] as const) : (['general', 'complex'] as const);
    for (const slot of slots) {
      const choice = roles[slot];
      const info = choice ? modelInfo(choice, custom) : null;
      const ref = info ? keyRefOf(info) : null;
      if (!info || ref === null || present.has(ref)) continue;
      try {
        await resolveApiKey(info, deps.keys);
        present.set(ref, true);
      } catch {
        present.set(ref, false);
      }
    }
    return {
      local: deps.local,
      roles,
      custom,
      keyPresent: (ref) => present.get(ref) ?? false,
      online: (info) => modelOnline(info, settings),
      localModelPresent: deps.localModelPresent ?? (() => false),
      capReached: capReached(db, now()),
      classify: () => (deps.classify ?? defaultClassify)(turn.text, signal),
    };
  }

  function defaultClassify(text: string, s: AbortSignal): Promise<Route> {
    if (deps.local instanceof LocalLlama) return classifyLocal(text, deps.local, { signal: s });
    return Promise.reject(new ModelError('provider', 'aucun classifieur'));
  }

  function announce(role: Role, client: ModelClient, reason: RouteReason): void {
    emit({ kind: 'route', role, provider: client.provider, model: client.modelId, online: client.online, reason });
  }

  /** Client du rôle choisi par le routeur, annoncé par un événement `route`. */
  async function select(r: { role: Role; choice: RoleChoice | null; reason: RouteReason }): Promise<Active> {
    if (r.reason === 'cap') emit({ kind: 'warning', code: 'cap_reached', detail: r.role });
    if (r.role === 'local_simple' || !r.choice) {
      if (!localReady(deps.local)) throw new TurnError('no_model', r.reason === 'cap' ? AGENT_ERRORS_FR.cap_reached : AGENT_ERRORS_FR.no_model);
      announce('local_simple', deps.local, r.reason);
      return { role: 'local_simple', client: deps.local, info: null };
    }
    const info = modelInfo(r.choice, custom);
    if (!info) throw new TurnError('no_model', AGENT_ERRORS_FR.no_model);
    try {
      const client = await deps.clients.get(info);
      announce(r.role, client, r.reason);
      return { role: r.role, client, info };
    } catch (e) {
      // Clé disparue entre-temps, modèle local absent : repli comme pour une clé refusée.
      return fallbackAfter(r.role, info, modelOnline(info, settings), e);
    }
  }

  /** Rôle `general` (après repli) servi en ligne, si le tour peut encore quitter la machine. */
  function escalationTarget(): ModelInfo | null {
    if (taint.localOnly) return null;
    const { roles } = usableRoles(env, { offlineOnly: false });
    const resolved = resolveRole('general', roles, custom);
    if (resolved.role !== 'general' || !resolved.info) return null;
    return modelOnline(resolved.info, settings) ? resolved.info : null;
  }

  /**
   * Erreur d'un rôle en ligne : clé refusée, hors ligne, limite de débit (ou délai dépassé) →
   * rôle suivant de la chaîne `complex → general → local_simple`, avec `fallback_local` en
   * arrivant au local. Toute autre erreur termine le tour.
   */
  async function fallbackAfter(role: Role, info: ModelInfo | null, online: boolean, e: unknown): Promise<Active> {
    const code = e instanceof ModelError ? e.code : e instanceof RouteError ? 'offline' : null;
    if (!online || code === null || !RETRYABLE.has(code)) throw e;
    const { roles } = usableRoles(env, { offlineOnly: taint.localOnly });
    for (let next = nextInChain(role); next !== null; next = nextInChain(next)) {
      if (next === 'local_simple') {
        if (!localReady(deps.local)) break;
        emit({ kind: 'warning', code: 'fallback_local', detail: role });
        announce('local_simple', deps.local, 'fallback');
        return { role: 'local_simple', client: deps.local, info: null };
      }
      const resolved = resolveRole(next, roles, custom);
      if (resolved.role !== next || !resolved.info || sameModel(resolved.info, info)) continue;
      try {
        const client = await deps.clients.get(resolved.info);
        announce(next, client, 'fallback');
        return { role: next, client, info: resolved.info };
      } catch {
        // Ce rôle échoue aussi (clé absente) : le suivant.
      }
    }
    if (code === 'bad_key') throw new TurnError('bad_key', AGENT_ERRORS_FR.bad_key);
    throw new TurnError('no_model', AGENT_ERRORS_FR.no_model_offline);
  }

  /** Un appel du modèle, borné par son délai et par l'annulation du tour. */
  async function callModel(client: ModelClient, msgs: ChatMessage[], tools: ToolDef[], timeoutMs: number): Promise<CompleteResult> {
    const controller = new AbortController();
    let timedOut = false;
    const stop = new Promise<never>((_, reject) => {
      const onTurnAbort = () => {
        controller.abort(signal.reason);
        reject(signal.reason);
      };
      if (signal.aborted) onTurnAbort();
      signal.addEventListener('abort', onTurnAbort, { once: true });
      const timer = setTimeout(() => {
        timedOut = true;
        const error = new ModelError('offline', 'délai de réponse du modèle dépassé');
        controller.abort(error);
        reject(error);
      }, timeoutMs);
      controller.signal.addEventListener('abort', () => {
        clearTimeout(timer);
        signal.removeEventListener('abort', onTurnAbort);
      });
    });
    stop.catch(() => {});
    try {
      return await Promise.race([
        client.complete({
          system: AGENT_SYSTEM_PROMPT_FR,
          // Copie : le modèle ne garde aucune référence à l'historique du tour.
          messages: structuredClone(msgs),
          tools,
          signal: controller.signal,
          maxOutputTokens: MAX_OUTPUT_TOKENS,
          // A cancelled (or timed-out) call streams nothing more: late deltas are dropped.
          ...(client.kind === 'local'
            ? {}
            : {
                onTextDelta: (delta: string) => {
                  if (!signal.aborted && !controller.signal.aborted) emit({ kind: 'text', delta });
                },
              }),
        }),
        stop,
      ]);
    } catch (e) {
      if (timedOut) throw new ModelError('offline', 'délai de réponse du modèle dépassé');
      throw e;
    } finally {
      if (!controller.signal.aborted) controller.abort();
    }
  }

  function recordModelUsage(active: Active, res: CompleteResult): void {
    try {
      recordUsage(db, {
        ts: now().getTime(),
        turnId: turn.turnId,
        role: active.role,
        provider: (active.info?.provider ?? 'local') as ModelProvider,
        model: active.client.modelId,
        ...(active.info?.baseUrl ? { baseUrl: active.info.baseUrl } : {}),
        inputTokens: res.usage.inputTokens,
        outputTokens: res.usage.outputTokens,
      });
    } catch (e) {
      log.warn('consommation du modèle non enregistrée :', e instanceof Error ? e.name : 'erreur');
    }
  }

  /** Réponse du modèle local inutilisable : vide, ou un appel mal formé, inconnu ou invalide. */
  function isInvalidResponse(res: CompleteResult): boolean {
    if (res.toolCalls.length === 0) return res.text.trim() === '';
    return res.toolCalls.some((c) => {
      const spec = deps.registry.get(c.name);
      return c.invalid === true || !spec || !spec.input.safeParse(c.args).success;
    });
  }

  /** Appel en trop dans une même réponse du modèle : jamais exécuté, refus au journal. */
  function refuseExtraCall(): string {
    auditResult(db, { callId: randomUUID(), status: 'refused', durationMs: 0, error: 'too_many_calls' });
    return renderToolOutput({ output: 'trusted' }, { error: 'too_many_calls', message: TOOL_REFUSALS_FR.too_many_calls });
  }

  /**
   * Un appel d'outil : outil inconnu, arguments invalides, puis Legba, exécution avec délai,
   * sortie rendue par `renderToolOutput` (tronquée puis encadrée si non fiable), détection
   * d'injection et contamination du tour, événements `tool` et audit `tool.result`.
   */
  async function runToolCall(call: ToolCall): Promise<string> {
    const callId = randomUUID();
    const started = Date.now();
    const spec = deps.registry.get(call.name);
    const audit = (status: ResultStatus, error?: string) =>
      auditResult(db, { callId, status, durationMs: Date.now() - started, ...(error ? { error } : {}) });

    if (!spec) {
      audit('error', 'unknown_tool');
      return renderToolOutput({ output: 'trusted' }, { error: 'unknown_tool', message: TOOL_REFUSALS_FR.unknown_tool });
    }
    // Panel feed label: brain-written template over the arguments, one plain line, shown as text only.
    let summary: string | undefined;
    const toolEvent = (status: 'running' | 'ok' | 'error' | 'denied' | 'refused', undoable = false) =>
      emit({ kind: 'tool', callId, tool: spec.name, status, undoable, ...(summary ? { summary } : {}) });

    // Appel mal formé (JSON illisible, entrée qui n'est pas un objet) : jamais exécuté.
    const parsed = call.invalid ? null : spec.input.safeParse(call.args);
    if (!parsed || !parsed.success) {
      const issues = parsed
        ? parsed.error.issues.map((issue) => ({ path: issue.path.map(String).join('.'), message: issue.message }))
        : [{ path: '', message: 'appel illisible' }];
      toolEvent('error');
      audit('error', 'invalid_args');
      return renderToolOutput(spec, { error: 'invalid_args', message: TOOL_REFUSALS_FR.invalid_args, issues });
    }
    let input: unknown = parsed.data;
    if (spec.resolve) {
      try {
        input = spec.resolve(input, { conversationId: conv.id });
      } catch (e) {
        toolEvent('error');
        audit('error', 'resolve');
        return renderToolOutput(spec, toolErrorOf(e));
      }
    }
    // The card's summary (and memory bookkeeping): a failing summary falls back to the tool name.
    let cardSummary: string;
    try {
      cardSummary = spec.summarize(input, { conversationId: conv.id, ...(ownerText !== undefined ? { ownerText } : {}) });
    } catch {
      cardSummary = spec.name;
    }
    // A label is never worth failing the call over.
    summary = clip(cleanText(cardSummary), 200) || undefined;
    const logTool = (status: TurnResult['tools'][number]['status']) => toolLog.push({ name: spec.name, summary: spec.logLabel ?? cardSummary, status });

    // A source the user refused is never read: hard stop, no confirmation possible.
    if (spec.source !== undefined && sourcePolicy(settings, spec.source) === 'refuse') {
      toolEvent('denied');
      audit('denied', 'source_refused');
      logTool('denied');
      return renderToolOutput(spec, { error: 'source_refused', message: TOOL_REFUSALS_FR.source_refused });
    }

    // Donnée réservée au local dans le tour : elle pourrait sortir par les arguments d'un outil
    // réseau. Refus sans confirmation possible, l'outil n'est pas lancé.
    if (taint.localOnly && spec.egress) {
      toolEvent('denied');
      audit('denied', 'local_only');
      logTool('denied');
      return renderToolOutput(spec, { error: 'local_only', message: TOOL_REFUSALS_FR.local_only });
    }

    // Owner-only (creating an automation): never from content Ifa read, never from a turn the owner did not ask for in
    // words (an automation, an event, a tap, a hotkey).
    if (OWNER_ONLY_TOOLS.has(spec.name) && (taint.tainted || ownerText === undefined)) {
      toolEvent('refused');
      audit('refused', 'owner_only');
      logTool('refused');
      return renderToolOutput(spec, { error: 'owner_only', message: TOOL_REFUSALS_FR.owner_only });
    }

    // A refusal known before asking (arguments the tool would refuse, an id the turn never saw): no card for an
    // action that cannot happen.
    const early = spec.precheck?.(input, { turnId: turn.turnId, taint: { tainted: taint.tainted, localOnly: taint.localOnly } }) ?? null;
    if (early) {
      toolEvent('denied');
      audit('denied', early.code);
      logTool('denied');
      return renderToolOutput(spec, { error: early.code, message: early.message });
    }

    const decision = await gate(
      {
        turnId: turn.turnId,
        callId,
        spec,
        input,
        trigger: turn.trigger,
        tainted: taint.tainted,
        summary: cardSummary,
        ...(ownerText !== undefined ? { ownerText } : {}),
      },
      {
        db,
        policy: loadPolicy(db, deps.home),
        broker: deps.broker,
        core: deps.core,
        signal,
        ...(deps.standing ? { standing: deps.standing } : {}),
      },
    );
    if (decision.verdict === 'refused' && 'reason' in decision && !signal.aborted) {
      // The owner is away: the action waits for them (the run's card offers « Lancer maintenant »).
      waiting.push({ tool: spec.name, summary: summary ?? spec.name });
      toolEvent('refused');
      audit('refused', 'owner_absent');
      logTool('refused');
      return renderToolOutput(spec, { error: 'owner_absent', message: TOOL_REFUSALS_FR.owner_absent });
    }
    if (decision.verdict !== 'run' || signal.aborted) {
      const status = decision.verdict === 'denied' ? 'denied' : 'refused';
      toolEvent(status);
      audit(status);
      logTool(status);
      return renderToolOutput(spec, { error: status, message: TOOL_REFUSALS_FR[status] });
    }

    toolEvent('running');
    if (spec.sideEffects) sideEffectsRan = true;
    // Untrusted content entering the turn: scanned for injections, then the turn's flags.
    // The owner's local-only sources always apply; a tool's own flags only add to them.
    const absorb = (shown: Pick<AnyToolSpec, 'output' | 'source'>, output: unknown, raw: string, override: string | undefined) => {
      if (shown.output === 'untrusted') {
        const patterns = detectSuspicious(raw, deps.registry.names());
        reportSuspicious({ db, emit: deps.emit }, { turnId: turn.turnId, source: shown.source ?? 'tool', patterns });
        if (patterns.length > 0) taint.markSuspicious();
      }
      taint.absorb({ output: spec.flags ? 'trusted' : shown.output, source: shown.source }, override);
      if (spec.flags) taint.absorbFlags(spec.flags(output));
    };
    try {
      const output = await runWithTimeout(spec, input, callId, decision.approval);
      // The precise source is known only after the run (e.g. the app shown on screen): a refused
      // one means the output is dropped before the model or the taint ever sees it.
      const override = sourceOverrideOf(output);
      if (override === null || (override !== undefined && sourcePolicy(settings, override) === 'refuse')) {
        toolEvent('denied');
        audit('denied', 'source_refused');
        logTool('denied');
        return renderToolOutput(spec, { error: 'source_refused', message: TOOL_REFUSALS_FR.source_refused });
      }
      // A trusted tool may hand back stored text an earlier tainted turn wrote (ambiguity candidates).
      const shown: Pick<AnyToolSpec, 'output' | 'source'> = isUntrustedOutput(output)
        ? { output: 'untrusted', source: spec.source ?? 'ifa' }
        : spec;
      const ctxFlags = { tainted: taint.tainted, localOnly: taint.localOnly };
      absorb(shown, output, JSON.stringify(output) ?? 'null', override);
      // A screen tool saw local-only content with no listed source (the core's tag).
      if (outputField(output, 'localOnly') === true) taint.markLocalOnly();
      // An `{error}` result (ambiguity, nothing done) has nothing to undo.
      const undoable = typeof spec.undo === 'function' && !isErrorOutput(output);
      if (undoable) {
        deps.undo.remember(callId, (s) =>
          spec.undo!(output, { turnId: turn.turnId, callId, signal: s, taint: ctxFlags, conversationId: conv.id }),
        );
      }
      toolEvent('ok', undoable);
      audit('ok');
      logTool('ok');
      return renderToolOutput(shown, output);
    } catch (e) {
      const err = toolErrorOf(e);
      if (e instanceof ToolError && e.untrusted) absorb(spec, undefined, e.message, undefined);
      // A step inside the tool (a screen action) needed the owner on a turn they did not start.
      if (err.error === 'owner_absent' && !signal.aborted) waiting.push({ tool: spec.name, summary: summary ?? spec.name });
      toolEvent('error');
      audit(err.error === 'timeout' ? 'timeout' : 'error', err.error);
      logTool('error');
      return renderToolOutput(spec, err);
    }
  }

  function isErrorOutput(output: unknown): boolean {
    return typeof output === 'object' && output !== null && Object.hasOwn(output, 'error');
  }

  function isUntrustedOutput(output: unknown): boolean {
    return typeof output === 'object' && output !== null && Object.hasOwn(output, UNTRUSTED_OUTPUT);
  }

  /**
   * `sourceOverride` a tool puts on its output object; `undefined` if absent, `null` if present but not a source name
   * (fails closed: the output is refused).
   */
  function sourceOverrideOf(output: unknown): string | null | undefined {
    if (typeof output !== 'object' || output === null || !Object.hasOwn(output, 'sourceOverride')) return undefined;
    const value = (output as { sourceOverride: unknown }).sourceOverride;
    return typeof value === 'string' ? value : null;
  }

  /** Own field `key` of a tool output object, else undefined. */
  function outputField(output: unknown, key: string): unknown {
    return typeof output === 'object' && output !== null && Object.hasOwn(output, key) ? (output as Record<string, unknown>)[key] : undefined;
  }

  async function runWithTimeout(spec: AnyToolSpec, input: unknown, callId: string, approval?: string): Promise<unknown> {
    const controller = new AbortController();
    const onTurnAbort = () => controller.abort(signal.reason);
    signal.addEventListener('abort', onTurnAbort, { once: true });
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(() => {
        const error = new DOMException('délai de l’outil dépassé', 'TimeoutError');
        controller.abort(error);
        reject(error);
      }, spec.timeoutMs ?? DEFAULT_TOOL_TIMEOUT_MS);
    });
    timeout.catch(() => {});
    try {
      return await Promise.race([
        spec.run(input, {
          turnId: turn.turnId,
          callId,
          signal: controller.signal,
          speechUnsafe: taint.speechUnsafe,
          taint: { tainted: taint.tainted, localOnly: taint.localOnly },
          conversationId: conv.id,
          trigger: turn.trigger,
          ...(ownerText !== undefined ? { ownerText } : {}),
          ...(approval ? { approval } : {}),
          ...(turn.automation && turn.trigger === 'schedule' ? { automation: turn.automation } : {}),
        }),
        timeout,
      ]);
    } finally {
      clearTimeout(timer);
      signal.removeEventListener('abort', onTurnAbort);
    }
  }

  /** Writes the turn's messages; returns the ids written (a failure keeps those already written). */
  function persist(): TurnResult['messageRange'] {
    const ids: number[] = [];
    try {
      // Every row of the turn carries the final speech flag, so any later slice of the history keeps it.
      for (const stored of produced) {
        const id = appendMessage(db, conv.id, taint.speechUnsafe ? { ...stored, speechUnsafe: true } : stored);
        ids.push(id);
        if (stored.message === userMessage) recordRecalls(db, id, userRecall);
      }
    } catch (e) {
      log.warn('messages du tour non enregistrés :', e instanceof Error ? e.name : 'erreur');
    }
    return ids.length > 0 ? { first: ids[0]!, last: ids.at(-1)! } : null;
  }
}
