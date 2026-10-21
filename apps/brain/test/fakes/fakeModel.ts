import type { LocalModelState } from '@ifa/protocol';
import type { CompleteRequest, CompleteResult, ModelClient, ToolCall } from '../../src/models/types.js';

/** Étape scriptée : une réponse, une erreur à lever, ou une fonction de la requête. */
export type FakeStep = CompleteResult | Error | ((req: CompleteRequest) => CompleteResult | Promise<CompleteResult>);

/** Requête enregistrée, sans le signal ni le rappel (copie profonde). */
export type RecordedRequest = Omit<CompleteRequest, 'signal' | 'onTextDelta'>;

export interface FakeModelOptions {
  kind?: 'local' | 'cloud';
  provider?: string;
  modelId?: string;
  online?: boolean;
  /** Modèle local : état rendu par `state()` (défaut `ready`). */
  state?: LocalModelState;
  /** Réponse quand le script est épuisé (défaut : erreur « script vide »). */
  otherwise?: FakeStep;
}

/**
 * Faux modèle : rend les réponses scriptées dans l'ordre et enregistre chaque `CompleteRequest`.
 * Le texte d'une réponse est aussi envoyé par `onTextDelta`, comme un vrai flux.
 */
export class FakeModel implements ModelClient {
  readonly kind: 'local' | 'cloud';
  readonly provider: string;
  readonly modelId: string;
  readonly online: boolean;
  readonly requests: RecordedRequest[] = [];
  private readonly script: FakeStep[];
  private readonly otherwise?: FakeStep;
  private currentState: LocalModelState;

  constructor(script: FakeStep[] = [], opts: FakeModelOptions = {}) {
    this.script = [...script];
    this.kind = opts.kind ?? 'cloud';
    this.provider = opts.provider ?? (this.kind === 'local' ? 'local' : 'fake');
    this.modelId = opts.modelId ?? (this.kind === 'local' ? 'fake-local' : 'fake-cloud');
    this.online = opts.online ?? this.kind === 'cloud';
    this.currentState = opts.state ?? 'ready';
    if (opts.otherwise) this.otherwise = opts.otherwise;
  }

  state(): LocalModelState {
    return this.currentState;
  }

  setState(state: LocalModelState): void {
    this.currentState = state;
  }

  /** Ajoute des étapes au script. */
  enqueue(...steps: FakeStep[]): void {
    this.script.push(...steps);
  }

  get calls(): number {
    return this.requests.length;
  }

  async complete(req: CompleteRequest): Promise<CompleteResult> {
    req.signal.throwIfAborted();
    const { signal: _signal, onTextDelta: _delta, ...rest } = req;
    this.requests.push(structuredClone(rest));
    const step = this.script.shift() ?? this.otherwise;
    if (step === undefined) throw new Error('script vide');
    if (step instanceof Error) throw step;
    const result = typeof step === 'function' ? await step(req) : structuredClone(step);
    if (result.text) req.onTextDelta?.(result.text);
    return result;
  }
}

/** Réponse texte finale. */
export const say = (text: string): CompleteResult => ({
  text,
  toolCalls: [],
  usage: { inputTokens: 10, outputTokens: 5 },
  finish: 'stop',
});

let seq = 0;
/** Réponse qui appelle des outils. */
export const callTools = (...calls: (Omit<ToolCall, 'id'> & { id?: string })[]): CompleteResult => ({
  text: '',
  toolCalls: calls.map((c) => ({ ...c, id: c.id ?? `appel-${++seq}` }) as ToolCall),
  usage: { inputTokens: 10, outputTokens: 5 },
  finish: 'tool_calls',
});
