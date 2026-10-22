import { randomUUID } from 'node:crypto';
import type { AgentEventMessage, Risk } from '@ifa/protocol';
import type { ApprovalAction } from '../tools/types.js';

export type ConfirmOutcome = 'approved' | 'refused' | 'timeout';

/** `approval` : jeton émis par le cœur au clic, seulement pour une action protégée approuvée. */
export interface ConfirmAnswer {
  outcome: ConfirmOutcome;
  approval?: string;
  /** The owner answered with a verified spoken « oui » / « non » (the core decided). */
  via?: 'voice';
}

export interface ConfirmRequest {
  turnId: string;
  tool: string;
  summary: string;
  risk: Risk;
  untrusted: boolean;
  /** Action protégée : le cœur en rédige le texte affiché et émet le jeton au clic. */
  action?: ApprovalAction;
  /** Approved by a click only, never by voice. */
  clickOnly?: true;
}

export const CONFIRM_TIMEOUT_MS = 60_000;

interface Pending {
  turnId: string;
  timer: ReturnType<typeof setTimeout>;
  resolve: (answer: ConfirmAnswer) => void;
}

/**
 * Demandes de confirmation par clic : émet `confirm`, attend `answer` (ou l'expiration, ou
 * l'annulation du tour), puis émet `confirm_closed`. Pas de sondage : un minuteur par demande.
 */
export class ConfirmBroker {
  private readonly pending = new Map<string, Pending>();

  constructor(
    private readonly emit: (ev: AgentEventMessage) => void,
    private readonly now: () => number = Date.now,
  ) {}

  /**
   * `signal` : annulation du tour ; la demande est alors refusée et fermée tout de suite (déjà
   * annulé : refus sans rien afficher).
   */
  ask(req: ConfirmRequest, timeoutMs: number = CONFIRM_TIMEOUT_MS, signal?: AbortSignal): Promise<ConfirmAnswer> {
    if (signal?.aborted) return Promise.resolve({ outcome: 'refused' });
    const requestId = randomUUID();
    return new Promise((resolve) => {
      const onAbort = () => this.close(requestId, 'refused');
      const timer = setTimeout(() => this.close(requestId, 'timeout'), timeoutMs);
      signal?.addEventListener('abort', onAbort, { once: true });
      this.pending.set(requestId, {
        turnId: req.turnId,
        timer,
        resolve: (answer) => {
          signal?.removeEventListener('abort', onAbort);
          resolve(answer);
        },
      });
      this.emit({
        kind: 'confirm',
        turnId: req.turnId,
        requestId,
        tool: req.tool,
        summary: req.summary,
        risk: req.risk,
        untrusted: req.untrusted,
        expiresAt: this.now() + timeoutMs,
        ...(req.action ? { action: req.action } : {}),
        ...(req.clickOnly ? { clickOnly: true } : {}),
      });
    });
  }

  /** Réponse relayée par le cœur (`agent.confirm`). Faux si la demande est inconnue ou déjà close. */
  answer(requestId: string, approved: boolean, approval?: string, via?: 'click' | 'voice'): boolean {
    const voice = via === 'voice';
    return approved ? this.close(requestId, 'approved', approval, voice) : this.close(requestId, 'refused', undefined, voice);
  }

  /** Le tour est annulé : ses demandes en attente sont refusées. */
  cancelTurn(turnId: string): void {
    for (const [requestId, p] of [...this.pending]) {
      if (p.turnId === turnId) this.close(requestId, 'refused');
    }
  }

  private close(requestId: string, outcome: ConfirmOutcome, approval?: string, voice = false): boolean {
    const p = this.pending.get(requestId);
    if (!p) return false;
    this.pending.delete(requestId);
    clearTimeout(p.timer);
    this.emit({ kind: 'confirm_closed', turnId: p.turnId, requestId, outcome });
    p.resolve({ outcome, ...(approval ? { approval } : {}), ...(voice ? { via: 'voice' as const } : {}) });
    return true;
  }
}
