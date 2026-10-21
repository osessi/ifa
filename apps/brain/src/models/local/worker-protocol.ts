import type { ChatHistoryItem, ChatModelFunctions } from 'node-llama-cpp';
import type { ChatResponse, LoadOptions } from './backend.js';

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
