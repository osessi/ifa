import {
  APICallError,
  LoadAPIKeyError,
  RetryError,
  jsonSchema,
  streamText,
  tool,
  type LanguageModel,
  type ModelMessage,
  type ToolSet,
} from 'ai';
import { registerSecret } from '../log/redact.js';
import { OLLAMA_DEFAULT_BASE_URL, isAllowedBaseUrl, isLoopback, languageModelFor } from './providers.js';
import {
  ModelError,
  type ChatMessage,
  type CompleteRequest,
  type CompleteResult,
  type ModelClient,
  type ModelProvider,
  type ToolCall,
  type ToolDef,
} from './types.js';

export interface CloudModelConfig {
  provider: ModelProvider;
  modelId: string;
  /** `null` : pas de clé (seul Ollama s'en passe ; ailleurs, `bad_key` à l'appel). */
  apiKey: string | null;
  baseUrl?: string;
}

export interface CloudModelDeps {
  /** `fetch` du SDK (tests : faux serveur, aucun réseau). */
  fetch?: typeof fetch;
  /** Modèle du SDK déjà construit (tests : `MockLanguageModelV4`). */
  model?: LanguageModel;
}

/**
 * Client d'un modèle en ligne (ou Ollama) par le Vercel AI SDK. Un appel = un `streamText`
 * sans `execute` : le SDK ne lance aucun outil, la boucle reste celle du cerveau.
 * `toolChoice` est toujours `auto` (les modèles Claude récents refusent le choix forcé).
 */
export function createCloudModel(cfg: CloudModelConfig, deps: CloudModelDeps = {}): ModelClient {
  const { provider, modelId, apiKey } = cfg;
  if (apiKey) registerSecret(apiKey);
  // Seuls DashScope (espace propre à l'utilisateur), Ollama et les points d'accès compatibles
  // OpenAI ont une URL réglable ; les autres gardent l'URL fixe du fournisseur.
  const baseUrl =
    provider === 'dashscope' || provider === 'ollama' || provider === 'openai-compatible' ? cfg.baseUrl : undefined;
  const needsKey = provider !== 'ollama' && provider !== 'openai-compatible';
  const local = provider === 'ollama' ? (baseUrl ?? OLLAMA_DEFAULT_BASE_URL) : provider === 'openai-compatible' ? baseUrl : undefined;
  // Ollama et les points d'accès compatibles passent par ce client (`kind: 'cloud'`) mais restent
  // hors ligne sur la boucle locale.
  const online = local === undefined ? true : !isLoopback(local);
  let model: LanguageModel | undefined = deps.model;
  const sdkModel = (): LanguageModel => {
    if (needsKey && !apiKey) throw new ModelError('bad_key', `aucune clé pour ${provider}`);
    if (provider === 'openai-compatible' && !(baseUrl && isAllowedBaseUrl(baseUrl))) {
      throw new ModelError('provider', 'URL du point d’accès absente ou refusée (https, ou http local)');
    }
    if (provider === 'dashscope' && baseUrl !== undefined && !(baseUrl.startsWith('https://') && isAllowedBaseUrl(baseUrl))) {
      throw new ModelError('provider', 'URL DashScope refusée (https seulement)');
    }
    model ??= languageModelFor({ provider, modelId, apiKey: apiKey ?? '', baseUrl, fetch: deps.fetch });
    return model;
  };

  return {
    kind: 'cloud',
    provider,
    modelId,
    online,
    async complete(req: CompleteRequest): Promise<CompleteResult> {
      try {
        return await run(sdkModel(), req);
      } catch (e) {
        if (req.signal.aborted) throw req.signal.reason ?? e;
        throw toModelError(e);
      }
    },
  };
}

async function run(model: LanguageModel, req: CompleteRequest): Promise<CompleteResult> {
  const result = streamText({
    model,
    instructions: req.system,
    messages: req.messages.map(toModelMessage),
    tools: toToolSet(req.tools),
    toolChoice: 'auto',
    maxOutputTokens: req.maxOutputTokens,
    abortSignal: req.signal,
    // Les erreurs remontent par le flux ; le SDK ne doit rien imprimer lui-même.
    onError: () => {},
  });

  let text = '';
  const toolCalls: ToolCall[] = [];
  let finish: CompleteResult['finish'] = 'stop';
  const usage = { inputTokens: 0, outputTokens: 0 };
  for await (const part of result.fullStream) {
    switch (part.type) {
      case 'text-delta':
        text += part.text;
        req.onTextDelta?.(part.text);
        break;
      case 'tool-call': {
        const call: ToolCall = { id: part.toolCallId, name: part.toolName, args: part.input };
        // JSON illisible ou outil inconnu (`invalid` du SDK), ou entrée qui n'est pas un objet.
        const input = part.input as unknown;
        if (('invalid' in part && part.invalid) || typeof input !== 'object' || input === null || Array.isArray(input)) {
          call.invalid = true;
        }
        toolCalls.push(call);
        break;
      }
      case 'error':
        throw part.error;
      case 'abort':
        req.signal.throwIfAborted();
        throw new ModelError('provider', 'appel interrompu');
      case 'finish':
        finish = mapFinish(part.finishReason);
        usage.inputTokens = part.totalUsage.inputTokens ?? 0;
        usage.outputTokens = part.totalUsage.outputTokens ?? 0;
        break;
    }
  }
  if (toolCalls.length > 0 && finish === 'stop') finish = 'tool_calls';
  return { text, toolCalls, usage, finish };
}

function mapFinish(reason: string): CompleteResult['finish'] {
  switch (reason) {
    case 'tool-calls':
      return 'tool_calls';
    case 'length':
      return 'length';
    case 'content-filter':
      return 'refusal';
    case 'error':
      throw new ModelError('provider', 'le fournisseur a interrompu la réponse');
    default:
      return 'stop';
  }
}

function toModelMessage(message: ChatMessage): ModelMessage {
  switch (message.role) {
    case 'user':
      return { role: 'user', content: message.content };
    case 'assistant':
      return {
        role: 'assistant',
        content: [
          ...(message.content ? [{ type: 'text' as const, text: message.content }] : []),
          ...(message.toolCalls ?? []).map((call) => ({
            type: 'tool-call' as const,
            toolCallId: call.id,
            toolName: call.name,
            input: call.args,
          })),
        ],
      };
    case 'tool':
      return {
        role: 'tool',
        content: [
          {
            type: 'tool-result',
            toolCallId: message.callId,
            toolName: message.name,
            output: { type: 'text', value: message.content },
          },
        ],
      };
  }
}

/** Outils déclarés sans `execute`, dans l'ordre reçu (préfixe stable pour le cache). */
function toToolSet(tools: ToolDef[]): ToolSet {
  const set: ToolSet = {};
  for (const def of tools) {
    set[def.name] = tool({ description: def.description, inputSchema: jsonSchema(def.parameters) });
  }
  return set;
}

const OFFLINE_CODES = new Set(['ECONNREFUSED', 'ECONNRESET', 'ENOTFOUND', 'EAI_AGAIN', 'ETIMEDOUT', 'ENETUNREACH', 'EHOSTUNREACH']);

function networkCode(e: unknown): string | undefined {
  for (let cur = e, depth = 0; cur && typeof cur === 'object' && depth < 5; depth++) {
    const code = (cur as { code?: unknown }).code;
    if (typeof code === 'string' && OFFLINE_CODES.has(code)) return code;
    cur = (cur as { cause?: unknown }).cause;
  }
  return undefined;
}

/** Erreur du SDK → `ModelError` ; seul un message court et masqué est gardé (jamais la cause). */
export function toModelError(e: unknown): ModelError {
  if (e instanceof ModelError) return e;
  const error = RetryError.isInstance(e) ? e.lastError : e;
  const message = error instanceof Error ? error.message : String(error);
  if (LoadAPIKeyError.isInstance(error)) return new ModelError('bad_key', message);
  if (APICallError.isInstance(error)) {
    const status = error.statusCode;
    if (status === 401 || status === 403) return new ModelError('bad_key', message);
    if (status === 429) return new ModelError('rate_limited', message);
    // Échec de `fetch` enveloppé par le SDK (« Cannot connect to API ») : pas de statut.
    if (status === undefined && (networkCode(error) || message.startsWith('Cannot connect'))) {
      return new ModelError('offline', message);
    }
    return new ModelError('provider', message);
  }
  if (networkCode(error) || (error instanceof TypeError && message === 'fetch failed')) {
    return new ModelError('offline', message);
  }
  return new ModelError('provider', message);
}
