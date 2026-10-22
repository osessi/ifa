import type { ChatHistoryItem, ChatModelFunctions } from 'node-llama-cpp';

/**
 * Interface du moteur du modèle local. Dans l'application, il tourne dans un processus séparé
 * (`worker.ts`, lancé par `worker-client.ts`) : le cerveau ne charge jamais de GGUF lui-même.
 */

export interface LoadOptions {
  modelPath: string;
  /** llama.cpp binary for this machine (`gpuBackend`): Metal when usable, Vulkan with enough video memory. */
  gpu: 'metal' | 'vulkan' | false;
  /** Couches sur le GPU, d'après le palier : 0 pour un palier processeur. */
  gpuLayers: 'auto' | 0;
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
  /** Faux si le moteur s'est arrêté depuis le chargement. */
  alive?(): boolean;
  /**
   * Arrêt à compter comme un plantage ? `false` seulement pour un arrêt voulu par le cerveau
   * (délai de grâce d'une annulation, fermeture) ; `null` : toujours en vie.
   */
  deathCounts?(): boolean | null;
}

export interface LoadEmbeddingOptions {
  modelPath: string;
  gpu: 'metal' | 'vulkan' | false;
  gpuLayers: 'auto' | 0;
  contextSize: number;
  threads: number;
}

/** Embedding model loaded in its own worker process. */
export interface LoadedEmbedding {
  /** One raw vector per text (at most 32 texts of at most 4 000 characters). */
  embed(texts: string[], signal?: AbortSignal): Promise<Float32Array[]>;
  dispose(): Promise<void>;
  /** Same meaning as on `LoadedModel`. */
  alive?(): boolean;
  deathCounts?(): boolean | null;
}

/** Moteur du modèle local (processus séparé ; tests : faux `LlamaChat`, aucun modèle chargé). */
export interface LlamaBackend {
  load(opts: LoadOptions): Promise<LoadedModel>;
  loadEmbedding?(opts: LoadEmbeddingOptions): Promise<LoadedEmbedding>;
}

/**
 * Le moteur s'est arrêté (plantage, délai dépassé, sortie non conforme) : le modèle n'est plus
 * chargé. `counts` faux : arrêt voulu par le cerveau (processus qui ne s'arrêtait pas après une
 * annulation), relancé sans compter comme un plantage.
 */
export class BackendCrashError extends Error {
  constructor(
    message: string,
    readonly counts: boolean = true,
  ) {
    super(message);
    this.name = 'BackendCrashError';
  }
}
