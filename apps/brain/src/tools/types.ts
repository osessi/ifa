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
   * Jeton émis par le cœur (clic ou biométrie) pour l'action d'`approval(input)` ; à joindre à
   * l'appel protégé du cœur, qui refuse sans lui.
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
  /** Vrai si l'outil ouvre un fichier avec une application (peut lancer du code) : au moins `external`. */
  opensFiles?: boolean;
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
   * Action protégée du cœur (corbeille, déplacement…) : obligatoire pour tout outil qui en
   * appelle une, et pour tout outil `irreversible`. Le cœur la décrit lui-même et émet le jeton
   * (clic ou biométrie) ; un tel outil n'est jamais exécuté sans demander.
   */
  approval?(input: I): ApprovalAction;
}

export const DEFAULT_TOOL_TIMEOUT_MS = 15_000;
