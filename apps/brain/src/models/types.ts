import { redact } from '../log/redact.js';
import type { ProviderId } from '../secrets/providers.js';
import type { ToolJsonSchema } from '../tools/registry.js';

export type { ProviderId };

/** Fournisseur d'un modèle : un fournisseur à clé, ou Ollama (sans clé, souvent local). */
export type ModelProvider = ProviderId | 'ollama';

/** Rôles du routeur ; `local_simple` est toujours le modèle local par palier (Task 8). */
export type Role = 'local_simple' | 'general' | 'complex' | 'vision';
/** Rôles qu'un modèle du catalogue (en ligne ou Ollama) peut tenir. */
export type CloudRole = Exclude<Role, 'local_simple'>;

export interface ToolCall {
  id: string;
  name: string;
  args: unknown;
}

export type ChatMessage =
  | { role: 'user'; content: string }
  | { role: 'assistant'; content: string; toolCalls?: ToolCall[] }
  | { role: 'tool'; callId: string; name: string; content: string };

/** Outil tel qu'envoyé aux fournisseurs (`ToolRegistry.toJsonSchemas()`). */
export type ToolDef = ToolJsonSchema;

export interface CompleteRequest {
  /** Identique d'un appel à l'autre (cache des fournisseurs) : la date va dans le message utilisateur. */
  system: string;
  messages: ChatMessage[];
  /** Ordre fixe, pour la même raison. */
  tools: ToolDef[];
  signal: AbortSignal;
  maxOutputTokens: number;
  onTextDelta?: (delta: string) => void;
}

export interface CompleteResult {
  text: string;
  toolCalls: ToolCall[];
  usage: { inputTokens: number; outputTokens: number };
  finish: 'stop' | 'tool_calls' | 'length' | 'refusal';
}

export interface ModelClient {
  readonly kind: 'local' | 'cloud';
  readonly provider: string;
  readonly modelId: string;
  /** Faux si rien ne quitte la machine (modèle local, Ollama sur la boucle locale). */
  readonly online: boolean;
  /** Un seul appel au modèle ; les outils ne sont jamais exécutés ici. Annulé par `signal`. */
  complete(req: CompleteRequest): Promise<CompleteResult>;
}

export type ModelErrorCode = 'bad_key' | 'offline' | 'rate_limited' | 'refused' | 'provider';

/** Erreur d'un modèle ; le message est masqué par `redact` (il peut citer une clé). */
export class ModelError extends Error {
  constructor(
    readonly code: ModelErrorCode,
    message: string,
  ) {
    super(redact(message));
    this.name = 'ModelError';
  }
}

export interface RoleChoice {
  provider: ModelProvider;
  model: string;
}

/** Réglage `models.roles` ; `null` : rôle non configuré (aucun fournisseur imposé). */
export interface RolesConfig {
  general: RoleChoice | null;
  complex: RoleChoice | null;
  vision: RoleChoice | null;
}
