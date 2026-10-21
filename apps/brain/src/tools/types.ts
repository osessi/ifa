import type { z } from 'zod';
import type { Risk } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import type { TaintFlags } from '../legba/untrusted.js';
import type { Embedder } from '../memory/embedding/embedder.js';
import type { VectorIndex } from '../memory/vectors.js';
import type { RpcServer } from '../rpc/server.js';

export type { Risk };

/** Appels du cerveau vers le cœur (`RpcServer.request`, typé sur `coreMethods`). */
export type CoreClient = Pick<RpcServer, 'request'>;

/** Contexte d'exécution d'un outil autorisé par Legba. */
export interface ToolCtx {
  turnId: string;
  callId: string;
  signal: AbortSignal;
  /**
   * Jeton émis par le cœur (clic ou biométrie) pour l'action d'`approval(input)` ; à joindre à
   * l'appel protégé du cœur, qui refuse sans lui.
   */
  approval?: string;
  /** The turn's flags when the tool starts (snapshot); `taint.localOnly`: nothing may go to an online model. */
  taint: TaintFlags;
  conversationId: string;
  /** Trigger of the turn (screen sessions not started by the owner confirm their first action). */
  trigger?: 'text' | 'voice' | 'shortcut';
}

/** Action du cœur décrite de façon structurée : le cœur en rédige lui-même l'invite. */
export interface ApprovalAction {
  tool: string;
  params: Record<string, unknown>;
}

export interface ToolSpec<I = unknown, O = unknown> {
  /** `^[a-z][a-z0-9_]{0,63}$` (contrainte des fournisseurs). */
  name: string;
  description: string;
  risk: Risk;
  sideEffects: boolean;
  /** Vrai si l'outil ouvre un fichier avec une application (peut lancer du code) : au moins `external`. */
  opensFiles?: boolean;
  output: 'trusted' | 'untrusted';
  source?: string;
  /**
   * Vrai si l'outil envoie ses arguments hors de la machine (réseau) : refusé dès que le tour
   * contient une donnée réservée au local, qui pourrait sortir par ces arguments.
   */
  egress?: boolean;
  input: z.ZodType<I>;
  /** Module the tool belongs to (a built-in module id, or an installed module's slug). */
  module?: string;
  /** Input schema sent to providers instead of `input`'s (a module tool's pinned schema); an object schema. */
  jsonSchema?: Record<string, unknown>;
  /**
   * The turn's taint from this output, replacing `output === 'untrusted'` (wrapping still follows `output`):
   * for a tool whose output is only sometimes untrusted or local-only (recalled memories).
   */
  flags?(output: O): Partial<TaintFlags>;
  /** Arguments are content (memories): audited as `{ redacted: true, length }` only, never as given. */
  redactArgs?: true;
  /** Défaut 15 000 ms. */
  timeoutMs?: number;
  /**
   * Fixes what the call acts on once, before the summary and the gate: `run` gets the same input, so the owner
   * approves exactly what runs (« oublie ça » while a new capture lands).
   */
  resolve?(input: I, ctx: { conversationId: string }): I;
  /** Français, pour la bulle. */
  summarize(input: I, ctx?: { conversationId: string }): string;
  /** A refusal decided before Legba's gate, so the owner is never asked to approve a call that would be refused. */
  precheck?(input: I, ctx: { turnId: string; taint: TaintFlags }): ToolError | null;
  run(input: I, ctx: ToolCtx): Promise<O>;
  undo?(output: O, ctx: ToolCtx): Promise<void>;
  targets?(input: I): { apps?: string[]; paths?: string[] };
  /**
   * Action protégée du cœur (corbeille, déplacement…) : obligatoire pour tout outil qui en
   * appelle une, et pour tout outil `irreversible`. Le cœur la décrit lui-même et émet le jeton
   * (clic ou biométrie) ; un tel outil n'est jamais exécuté sans demander. `null`: no protected
   * action for this input (a module tool whose arguments fit the card).
   */
  approval?(input: I): ApprovalAction | null;
}

export const DEFAULT_TOOL_TIMEOUT_MS = 15_000;

/** Lecture des réglages (`null` : réglage absent). */
export interface SettingsReader {
  get(key: string): unknown;
}

/** Dépendances injectées des outils : rien n'atteint l'OS ni le réseau sans elles. */
export interface ToolDeps {
  core: CoreClient;
  fetch: typeof fetch;
  settings: SettingsReader;
  now: () => Date;
  /** Fuseau de l'utilisateur ; défaut : celui du système. */
  timeZone?: string;
  /** Dossier personnel pour développer `~` des chemins interdits ; défaut `os.homedir()`. */
  home?: string;
  /** Memory (the memory service); absent → no memory tools. */
  memory?: ToolMemory;
}

/** What the memory tools reach: the database, the vector index and the background worker. */
export interface ToolMemory {
  db: Db;
  index: VectorIndex | null;
  /** The embedder of the moment (it can change or go away); `null`: words only. */
  embedder(): Embedder | null;
  /** Tells the background worker (Zangbeto) there is new work. */
  kick(reason: 'episode' | 'forget'): void;
}

/** Erreur d'outil rendue au modèle telle quelle : `{error: code, message}` (français court). */
export class ToolError extends Error {
  /** The message comes from outside Ifa (a module's error text): wrapped, scanned and tainting like an untrusted output. */
  readonly untrusted: boolean;
  constructor(
    readonly code: string,
    message: string,
    o: { untrusted?: boolean } = {},
  ) {
    super(message);
    this.name = 'ToolError';
    this.untrusted = o.untrusted === true;
  }
}
