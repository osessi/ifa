import { redact } from '../log/redact.js';
import type { ProviderId } from '../secrets/providers.js';
import type { ToolJsonSchema } from '../tools/registry.js';

export type { ProviderId };

/** Fournisseur d'une fiche du catalogue : un fournisseur à clé, ou Ollama (sans clé, souvent local). */
export type CatalogProvider = ProviderId | 'ollama';
/**
 * Fournisseur d'un modèle choisi : en plus, `openai-compatible`, point d'accès compatible OpenAI
 * défini par l'utilisateur (URL https, ou http sur la boucle locale), avec ou sans clé (clé d'un
 * fournisseur personnalisé enregistré, `keySlug`).
 */
export type ModelProvider = CatalogProvider | 'openai-compatible' | 'local';
/** Fournisseurs servis par le Vercel AI SDK (tout sauf le modèle local llama.cpp). */
export type CloudProvider = Exclude<ModelProvider, 'local'>;

/** Rôles du routeur ; `local_simple` est toujours le modèle local par palier (Task 8). */
export type Role = 'local_simple' | 'general' | 'complex' | 'vision';
/** Rôles qu'un modèle du catalogue (en ligne ou Ollama) peut tenir. */
export type CloudRole = Exclude<Role, 'local_simple'>;

export interface ToolCall {
  id: string;
  name: string;
  args: unknown;
  /**
   * Appel mal formé selon le SDK (JSON illisible, outil inconnu) ou entrée qui n'est pas un objet :
   * à rendre au modèle comme une erreur, jamais à exécuter.
   */
  invalid?: true;
}

/**
 * Largest image sent to a model, before base64 (keeps a JSON-RPC message under 1 MB). Mirrors
 * `MAX_IMAGE_BYTES` in `crates/ifa-screen/src/image.rs`.
 */
export const MAX_IMAGE_BYTES = 600_000;

/** Part of a user message; `image` is base64 and only ever goes to a `vision` model. */
export type ContentPart =
  | { type: 'text'; text: string }
  | { type: 'image'; mime: 'image/jpeg' | 'image/png'; data: string };

/** True if any user message carries an image: such a request only goes to a `vision` model. */
export const hasImage = (messages: readonly ChatMessage[]): boolean =>
  messages.some((m) => m.role === 'user' && Array.isArray(m.content) && m.content.some((p) => p.type === 'image'));

export type ChatMessage =
  | { role: 'user'; content: string | ContentPart[] }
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
  /**
   * `refusal` : le fournisseur a refusé ou filtré la réponse (filtre de contenu). Un refus n'est
   * pas une `ModelError` : il arrive ici, avec le texte éventuel déjà produit.
   */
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

/**
 * `forbidden_origin` : l'URL du point d'accès ne correspond pas à l'origine à laquelle le cœur a
 * lié la clé (réglage altéré) ; la clé n'est pas envoyée.
 */
export type ModelErrorCode = 'bad_key' | 'offline' | 'rate_limited' | 'refused' | 'provider' | 'forbidden_origin';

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
  /** `local` : `model` est l'identifiant d'un modèle de la bibliothèque locale. */
  provider: ModelProvider;
  model: string;
  /** Seulement pour `openai-compatible` : désigne le point d'accès. */
  baseUrl?: string;
}

/** Fiche d'un modèle utilisable : catalogue, modèle personnalisé ou « autre modèle » sans fiche. */
export interface ModelInfo {
  provider: ModelProvider;
  model: string;
  label: string;
  baseUrl?: string;
  /** `openai-compatible` : fournisseur personnalisé dont la clé est demandée au cœur. */
  keySlug?: string;
  /** Appel d'outils pris en charge (requis pour `general` et `complex`). */
  tools: boolean;
  /** Images en entrée (requis pour `vision`). */
  vision: boolean;
  priceInPerM: number | null;
  priceOutPerM: number | null;
  /** `local` : modèle de la bibliothèque locale (llama.cpp), sans clé ni coût. */
  source: 'catalog' | 'custom' | 'unknown' | 'local';
}

/** Réglage `models.roles` ; `null` : rôle non configuré (aucun fournisseur imposé). */
export interface RolesConfig {
  general: RoleChoice | null;
  complex: RoleChoice | null;
  vision: RoleChoice | null;
}
