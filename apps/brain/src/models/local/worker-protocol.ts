import type { ChatHistoryItem, ChatModelFunctions } from 'node-llama-cpp';
import type { ChatResponse, LoadEmbeddingOptions, LoadOptions } from './backend.js';

/**
 * Protocole cerveau ↔ processus du modèle local : une ligne JSON par message (stdin du
 * processus pour les requêtes, stdout pour les réponses ; stderr : journaux).
 */
export type WorkerRequest =
  | { id: number; op: 'load'; options: LoadOptions }
  | {
      id: number;
      op: 'generate';
      sequence: 0 | 1;
      history: ChatHistoryItem[];
      options: {
        functions?: ChatModelFunctions;
        /** Grammaire GBNF (texte), compilée et gardée en cache par le processus. */
        grammar?: string;
        maxTokens: number;
        lastEvaluationContextWindow?: { history?: ChatHistoryItem[]; minimumOverlapPercentageToPreventContextShift?: number };
        /** Envoyer le texte au fil de l'eau (`{id, text}`). */
        stream: boolean;
      };
    }
  | { id: number; op: 'load_embedding'; options: LoadEmbeddingOptions }
  /** Answer `{ vectors: string[] }`, one `encodeVector` per text. */
  | { id: number; op: 'embed'; texts: string[] }
  | { id: number; op: 'cancel'; target: number }
  | { id: number; op: 'dispose' };

export interface GenerateResult {
  response: ChatResponse;
  tokens: { input: number; output: number } | null;
}

export type WorkerMessage =
  | { id: number; text: string }
  | { id: number; result: unknown }
  | { id: number; error: { message: string; aborted: boolean } };

/** Limits of one `embed` request. */
export const EMBED_MAX_TEXTS = 32;
export const EMBED_MAX_CHARS = 4_000;

/** Float32 little-endian, base64. */
export function encodeVector(vector: ArrayLike<number>): string {
  const view = new DataView(new ArrayBuffer(vector.length * 4));
  for (let i = 0; i < vector.length; i++) view.setFloat32(i * 4, vector[i]!, true);
  return Buffer.from(view.buffer).toString('base64');
}

/** Inverse of `encodeVector`; `null` if the bytes are not a whole number of floats. */
export function decodeVector(base64: string): Float32Array | null {
  const bytes = Buffer.from(base64, 'base64');
  if (bytes.length % 4 !== 0) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  const out = new Float32Array(bytes.length / 4);
  for (let i = 0; i < out.length; i++) out[i] = view.getFloat32(i * 4, true);
  return out;
}
