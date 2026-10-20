import { existsSync } from 'node:fs';
import { join } from 'node:path';
import type { HardwareInfo, LocalModelState, Residency } from '@ifa/protocol';
import type { ChatHistoryItem, ChatModelFunctionCall, ChatModelFunctions, GbnfJsonSchema } from 'node-llama-cpp';
import { log } from '../../log.js';
import { ModelError, type ChatMessage, type CompleteRequest, type CompleteResult, type ModelClient, type ToolCall, type ToolDef } from '../types.js';
import { ON_DEMAND_IDLE_MS, TIERS, threadsFor, type ActiveTierId } from './tiers.js';

/** Dossier des fichiers GGUF dans `modelsDir`. */
export const LLM_SUBDIR = 'llm';

export interface LoadOptions {
  modelPath: string;
  gpu: 'metal' | false;
  contextSize: number;
  threads: number;
  /** Séquence 0 : l'agent ; séquence 1 : le classifieur (chacune garde son cache de préfixe). */
  sequences: 2;
}

export interface GenerateOptions {
  functions?: ChatModelFunctions;
  grammar?: unknown;
  maxTokens: number;
  signal?: AbortSignal;
  onTextChunk?: (text: string) => void;
  lastEvaluationContextWindow?: { history?: ChatHistoryItem[]; minimumOverlapPercentageToPreventContextShift?: number };
}

/** Réponse de `LlamaChat.generateResponse`, réduite à ce que le cerveau lit. */
export interface ChatResponse {
  response: string;
  functionCalls?: { functionName: string; params: unknown; raw?: unknown }[];
  lastEvaluation: { cleanHistory: ChatHistoryItem[]; contextWindow: ChatHistoryItem[] };
  metadata: { stopReason: string };
}

/** `LlamaChat` sur une séquence du contexte. */
export interface ChatLike {
  generateResponse(history: ChatHistoryItem[], options: GenerateOptions): Promise<ChatResponse>;
  /** Jetons consommés par la séquence depuis son ouverture. */
  tokens?(): { input: number; output: number };
}

export interface LoadedModel {
  chat(sequence: 0 | 1): ChatLike;
  /** Grammaire GBNF compilée (sortie contrainte). */
  grammar(gbnf: string): Promise<unknown>;
  dispose(): Promise<void>;
}

/** Accès à `node-llama-cpp` (tests : faux `LlamaChat`, aucun modèle chargé). */
export interface LlamaBackend {
  load(opts: LoadOptions): Promise<LoadedModel>;
}

/**
 * `node-llama-cpp`, chargé seulement au premier modèle : binaire précompilé de la plate-forme,
 * jamais de compilation ni de téléchargement ; journaux de llama.cpp vers stderr.
 */
export const nodeLlamaBackend: LlamaBackend = {
  async load({ modelPath, gpu, contextSize, threads, sequences }) {
    const { getLlama, LlamaChat, LlamaLogLevel, resolveChatWrapper } = await import('node-llama-cpp');
    const llama = await getLlama({
      gpu,
      build: 'never',
      skipDownload: true,
      progressLogs: false,
      logLevel: LlamaLogLevel.warn,
      logger: (level, message) => {
        if (level === LlamaLogLevel.error || level === LlamaLogLevel.fatal) log.error(`llama.cpp: ${message}`);
        else log.warn(`llama.cpp: ${message}`);
      },
    });
    try {
      const model = await llama.loadModel({ modelPath, gpuLayers: gpu ? 'auto' : 0 });
      const context = await model.createContext({ contextSize, threads, sequences });
      // Qwen3 : raisonnement désactivé (gabarit Qwen de node-llama-cpp) ; autres modèles : gabarit détecté.
      const chatWrapper = resolveChatWrapper(model, { customWrapperSettings: { qwen: { thoughts: 'discourage' } } });
      const chats = [0, 1].map(() => {
        const sequence = context.getSequence();
        const chat = new LlamaChat({ contextSequence: sequence, chatWrapper });
        return {
          generateResponse: (history: ChatHistoryItem[], options: GenerateOptions) =>
            chat.generateResponse(history, options as Parameters<typeof chat.generateResponse>[1]) as Promise<ChatResponse>,
          tokens: () => ({ input: sequence.tokenMeter.usedInputTokens, output: sequence.tokenMeter.usedOutputTokens }),
        } satisfies ChatLike;
      });
      return {
        chat: (index) => chats[index]!,
        grammar: (gbnf) => llama.createGrammar({ grammar: gbnf }),
        async dispose() {
          await context.dispose();
          await model.dispose();
          await llama.dispose();
        },
      };
    } catch (e) {
      await llama.dispose().catch(() => {});
      throw e;
    }
  },
};

/** Fichier local d'un modèle de la bibliothèque (`<modelsDir>/llm/<file>`). */
export interface LocalModelRef {
  id: string;
  file: string;
}

export interface LocalLlamaOptions {
  modelsDir: string;
  /** Dossier des GGUF (défaut `<modelsDir>/llm` ; banc d'essai : dossier de `fetch-llm.mjs`). */
  llmDir?: string;
  model: LocalModelRef;
  tier: ActiveTierId;
  hardware: HardwareInfo;
  residency: Residency;
  /** Réglage `models.local.enabled` (défaut vrai). */
  enabled?: boolean;
  backend?: LlamaBackend;
  idleMs?: number;
}

/** File d'attente par séquence : un seul appel à la fois sur une séquence. */
class Lane {
  private tail: Promise<unknown> = Promise.resolve();
  run<T>(task: () => Promise<T>): Promise<T> {
    const next = this.tail.then(task, task);
    this.tail = next.catch(() => {});
    return next;
  }
}

/**
 * Modèle local (llama.cpp) : rien ne quitte la machine. Les appels de fonction sont rendus au
 * cerveau, jamais exécutés ici. Fichier absent : `absent`, jamais de téléchargement automatique.
 * Au repos, aucune boucle active : seule une minuterie de déchargement en mode `on_demand`.
 */
export class LocalLlama implements ModelClient {
  readonly kind = 'local' as const;
  readonly provider = 'local';
  readonly online = false;
  readonly modelId: string;
  readonly modelsDir: string;
  readonly tier: ActiveTierId;
  readonly residency: Residency;
  private readonly modelPath: string;
  private readonly backend: LlamaBackend;
  private readonly enabled: boolean;
  private readonly idleMs: number;
  private readonly loadOptions: LoadOptions;
  private loaded: LoadedModel | null = null;
  private loading: Promise<LoadedModel> | null = null;
  private idleTimer: ReturnType<typeof setTimeout> | null = null;
  private active = 0;
  private callSeq = 0;
  private readonly lanes = [new Lane(), new Lane()] as const;
  private lastEvaluation: ChatResponse['lastEvaluation'] | null = null;

  constructor(opts: LocalLlamaOptions) {
    this.modelId = opts.model.id;
    this.modelsDir = opts.modelsDir;
    this.tier = opts.tier;
    this.residency = opts.residency;
    this.modelPath = join(opts.llmDir ?? join(opts.modelsDir, LLM_SUBDIR), opts.model.file);
    this.backend = opts.backend ?? nodeLlamaBackend;
    this.enabled = opts.enabled ?? true;
    this.idleMs = opts.idleMs ?? ON_DEMAND_IDLE_MS;
    const tier = TIERS[opts.tier];
    this.loadOptions = {
      modelPath: this.modelPath,
      gpu: tier.gpu ? 'metal' : false,
      contextSize: tier.contextSize,
      threads: threadsFor(opts.tier, opts.hardware),
      sequences: 2,
    };
  }

  /** `ready` : fichier présent (chargé, ou chargeable à la demande). */
  state(): LocalModelState {
    if (!this.enabled) return 'disabled';
    if (this.loading) return 'loading';
    if (this.loaded) return 'ready';
    return existsSync(this.modelPath) ? 'ready' : 'absent';
  }

  /** Charge le modèle (idempotent). Fichier absent ou désactivé : `ModelError('provider')`. */
  async load(): Promise<void> {
    await this.ensureLoaded();
  }

  async unload(): Promise<void> {
    this.clearIdle();
    const pending = this.loading;
    if (pending) await pending.catch(() => {});
    const model = this.loaded;
    this.loaded = null;
    this.lastEvaluation = null;
    if (model) await model.dispose();
  }

  private ensureLoaded(): Promise<LoadedModel> {
    if (this.loaded) return Promise.resolve(this.loaded);
    if (this.loading) return this.loading;
    if (!this.enabled) return Promise.reject(new ModelError('provider', 'modèle local désactivé'));
    if (!existsSync(this.modelPath)) {
      return Promise.reject(new ModelError('provider', 'modèle local absent : à télécharger dans les réglages'));
    }
    this.loading = this.backend
      .load(this.loadOptions)
      .then((model) => {
        this.loaded = model;
        return model;
      })
      .catch((e: unknown) => {
        throw e instanceof ModelError ? e : new ModelError('provider', `chargement du modèle local impossible : ${String((e as Error)?.message ?? e)}`);
      })
      .finally(() => {
        this.loading = null;
      });
    return this.loading;
  }

  /** Un appel sur une séquence, avec gestion de la minuterie d'inactivité. */
  async withSequence<T>(sequence: 0 | 1, task: (chat: ChatLike, model: LoadedModel) => Promise<T>): Promise<T> {
    this.active++;
    this.clearIdle();
    try {
      const model = await this.ensureLoaded();
      return await this.lanes[sequence].run(() => task(model.chat(sequence), model));
    } finally {
      this.active--;
      this.armIdle();
    }
  }

  async complete(req: CompleteRequest): Promise<CompleteResult> {
    req.signal.throwIfAborted();
    return this.withSequence(0, async (chat) => {
      const history = toHistory(req.system, req.messages);
      const before = chat.tokens?.();
      let response: ChatResponse;
      try {
        response = await chat.generateResponse(history, {
          functions: req.tools.length > 0 ? toFunctions(req.tools) : undefined,
          maxTokens: req.maxOutputTokens,
          signal: req.signal,
          onTextChunk: req.onTextDelta,
          lastEvaluationContextWindow: this.contextWindowFor(history),
        });
      } catch (e) {
        if (req.signal.aborted) throw req.signal.reason ?? e;
        throw e instanceof ModelError ? e : new ModelError('provider', `modèle local : ${String((e as Error)?.message ?? e)}`);
      }
      if (req.signal.aborted || response.metadata.stopReason === 'abort') {
        req.signal.throwIfAborted();
        throw new ModelError('provider', 'appel interrompu');
      }
      this.lastEvaluation = response.lastEvaluation;
      const after = chat.tokens?.();
      let text = response.response;
      let calls = response.functionCalls ?? [];
      if (calls.length === 0) {
        // Petits modèles : appel parfois écrit en texte au lieu du format du gabarit.
        const written = toolCallInText(text, req.tools);
        if (written) {
          calls = [written];
          text = '';
        }
      }
      const toolCalls = calls.map((call) => this.toToolCall(call, req.tools));
      const finish: CompleteResult['finish'] =
        toolCalls.length > 0 ? 'tool_calls' : response.metadata.stopReason === 'maxTokens' ? 'length' : 'stop';
      return {
        text,
        toolCalls,
        usage: {
          inputTokens: before && after ? after.input - before.input : 0,
          outputTokens: before && after ? after.output - before.output : 0,
        },
        finish,
      };
    });
  }

  /**
   * Fenêtre de la dernière évaluation, réutilisée si l'historique la prolonge (cache de préfixe
   * de la séquence) ; sinon le contexte est reconstruit depuis l'historique complet.
   */
  private contextWindowFor(history: ChatHistoryItem[]): GenerateOptions['lastEvaluationContextWindow'] {
    const last = this.lastEvaluation;
    if (!last || last.cleanHistory.length === 0 || last.cleanHistory.length > history.length) return undefined;
    const prefix = history.slice(0, last.cleanHistory.length);
    if (JSON.stringify(prefix) !== JSON.stringify(last.cleanHistory)) return undefined;
    return {
      history: [...last.contextWindow, ...history.slice(last.cleanHistory.length)],
      minimumOverlapPercentageToPreventContextShift: 0.5,
    };
  }

  private toToolCall(call: { functionName: string; params: unknown }, tools: ToolDef[]): ToolCall {
    const id = `local-${++this.callSeq}`;
    const def = tools.find((t) => t.name === call.functionName);
    const params = call.params;
    if (!def || typeof params !== 'object' || params === null || Array.isArray(params)) {
      return { id, name: call.functionName, args: params, invalid: true };
    }
    return { id, name: call.functionName, args: dropNullOptionals(params as Record<string, unknown>, def) };
  }

  private clearIdle(): void {
    if (this.idleTimer) clearTimeout(this.idleTimer);
    this.idleTimer = null;
  }

  private armIdle(): void {
    if (this.residency !== 'on_demand' || this.active > 0 || !this.loaded) return;
    this.clearIdle();
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null;
      if (this.active === 0) void this.unload().catch((e: unknown) => log.warn('déchargement du modèle local :', e));
    }, this.idleMs);
    this.idleTimer.unref?.();
  }
}

/**
 * Appel d'outil écrit en texte par le modèle, reconnu seulement si toute la réponse est un appel
 * à un outil déclaré : `{"name", "arguments"}` (éventuellement entre balises `<tool_call>` ou
 * dans un bloc de code), ou le nom de l'outil sur une ligne suivi de ses arguments JSON.
 */
export function toolCallInText(text: string, tools: ToolDef[]): { functionName: string; params: unknown } | null {
  const body = text
    .trim()
    .replace(/^<tool_call>\s*([\s\S]*?)\s*<\/tool_call>$/, '$1')
    .replace(/^```(?:json)?\s*([\s\S]*?)\s*```$/, '$1')
    .trim();
  const known = (name: unknown): name is string => typeof name === 'string' && tools.some((t) => t.name === name);
  const json = (s: string): unknown => {
    try {
      return JSON.parse(s);
    } catch {
      return undefined;
    }
  };
  const whole = json(body) as { name?: unknown; arguments?: unknown } | undefined;
  if (whole && typeof whole === 'object' && known(whole.name) && typeof whole.arguments === 'object' && whole.arguments !== null) {
    return { functionName: whole.name, params: whole.arguments };
  }
  const line = /^([a-z][a-z0-9_]{0,63})\s*\n\s*(\{[\s\S]*\})$/.exec(body);
  if (line && known(line[1])) {
    const params = json(line[2]!);
    if (params && typeof params === 'object') return { functionName: line[1]!, params };
  }
  return null;
}

/** Historique du cerveau → historique de `LlamaChat` (résultats d'outils joints à leur appel). */
export function toHistory(system: string, messages: ChatMessage[]): ChatHistoryItem[] {
  const history: ChatHistoryItem[] = [{ type: 'system', text: system }];
  const pending = new Map<string, ChatModelFunctionCall>();
  for (const message of messages) {
    switch (message.role) {
      case 'user':
        history.push({ type: 'user', text: message.content });
        break;
      case 'assistant': {
        const response: (string | ChatModelFunctionCall)[] = [];
        if (message.content) response.push(message.content);
        for (const call of message.toolCalls ?? []) {
          const item: ChatModelFunctionCall = { type: 'functionCall', name: call.name, params: call.args, result: undefined };
          pending.set(call.id, item);
          response.push(item);
        }
        history.push({ type: 'model', response });
        break;
      }
      case 'tool': {
        const item = pending.get(message.callId);
        if (item) item.result = message.content;
        break;
      }
    }
  }
  return history;
}

/** Fonctions déclarées au modèle, sans gestionnaire : `LlamaChat` les rend sans les exécuter. */
function toFunctions(tools: ToolDef[]): ChatModelFunctions {
  const functions: Record<string, { description: string; params: GbnfJsonSchema }> = {};
  for (const tool of tools) {
    functions[tool.name] = { description: tool.description, params: toGbnfSchema(tool.parameters) as GbnfJsonSchema };
  }
  return functions;
}

type Json = Record<string, unknown>;
const KEEP_STRING = ['minLength', 'maxLength'] as const;
const KEEP_ARRAY = ['minItems', 'maxItems'] as const;

/**
 * Schéma JSON d'un outil → sous-ensemble accepté par la grammaire de llama.cpp. La grammaire
 * exige toutes les propriétés : une propriété facultative devient « valeur ou null » (les `null`
 * sont retirés de l'appel rendu). Motifs, valeurs par défaut et bornes numériques sont retirés
 * (ils restent vérifiés par zod à l'exécution).
 */
export function toGbnfSchema(schema: unknown): Json {
  if (!schema || typeof schema !== 'object') return {};
  const s = schema as Json;
  const out: Json = {};
  if (Array.isArray(s.enum)) out.enum = s.enum;
  else if ('const' in s) out.const = s.const;
  else if (Array.isArray(s.oneOf) || Array.isArray(s.anyOf)) out.oneOf = ((s.oneOf ?? s.anyOf) as unknown[]).map(toGbnfSchema);
  // Une énumération, une constante ou une alternative se suffit (la grammaire lit d'abord `type`).
  if (s.type !== undefined && out.enum === undefined && !('const' in out) && out.oneOf === undefined) out.type = s.type;
  if (typeof s.description === 'string') out.description = s.description;
  if (s.type === 'string') {
    for (const k of KEEP_STRING) if (typeof s[k] === 'number') out[k] = s[k];
    if (s.format === 'date' || s.format === 'time' || s.format === 'date-time') out.format = s.format;
  }
  if (s.type === 'array') {
    if (s.items) out.items = toGbnfSchema(s.items);
    for (const k of KEEP_ARRAY) if (typeof s[k] === 'number') out[k] = s[k];
  }
  if (s.type === 'object') {
    const required = new Set(Array.isArray(s.required) ? (s.required as string[]) : []);
    const properties: Json = {};
    for (const [name, prop] of Object.entries((s.properties ?? {}) as Json)) {
      const converted = toGbnfSchema(prop);
      properties[name] = required.has(name) ? converted : { oneOf: [converted, { type: 'null' }] };
    }
    out.properties = properties;
  }
  return out;
}

/** Retire les propriétés facultatives laissées à `null` par la grammaire. */
function dropNullOptionals(params: Record<string, unknown>, def: ToolDef): Record<string, unknown> {
  const required = new Set(Array.isArray(def.parameters.required) ? (def.parameters.required as string[]) : []);
  return Object.fromEntries(Object.entries(params).filter(([k, v]) => v !== null || required.has(k)));
}
