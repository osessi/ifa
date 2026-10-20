import type { z } from 'zod';
import type { Risk } from '@ifa/protocol';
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
   * Jeton rendu par `auth.biometric` pour l'action d'`approval(input)` ; à joindre à l'appel
   * irréversible du cœur (qui refuse sans lui). Présent seulement après une biométrie acceptée.
   */
  approval?: string;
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
  output: 'trusted' | 'untrusted';
  source?: string;
  input: z.ZodType<I>;
  /** Défaut 15 000 ms. */
  timeoutMs?: number;
  /** Français, pour la bulle. */
  summarize(input: I): string;
  run(input: I, ctx: ToolCtx): Promise<O>;
  undo?(output: O, ctx: ToolCtx): Promise<void>;
  targets?(input: I): { apps?: string[]; paths?: string[] };
  /**
   * Obligatoire pour un outil `irreversible` : l'action exacte du cœur à faire approuver par
   * biométrie. Sans elle, Legba refuse l'appel.
   */
  approval?(input: I): ApprovalAction;
}

export const DEFAULT_TOOL_TIMEOUT_MS = 15_000;
