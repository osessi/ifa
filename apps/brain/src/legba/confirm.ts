import { randomUUID } from 'node:crypto';
import type { AgentEventMessage, Risk } from '@ifa/protocol';

export type ConfirmOutcome = 'approved' | 'refused' | 'timeout';

export interface ConfirmRequest {
  turnId: string;
  tool: string;
  summary: string;
  risk: Risk;
  untrusted: boolean;
}

export const CONFIRM_TIMEOUT_MS = 60_000;

interface Pending {
  turnId: string;
  timer: ReturnType<typeof setTimeout>;
  resolve: (outcome: ConfirmOutcome) => void;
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

  ask(req: ConfirmRequest, timeoutMs: number = CONFIRM_TIMEOUT_MS): Promise<ConfirmOutcome> {
    const requestId = randomUUID();
    return new Promise((resolve) => {
      const timer = setTimeout(() => this.close(requestId, 'timeout'), timeoutMs);
      this.pending.set(requestId, { turnId: req.turnId, timer, resolve });
      this.emit({
        kind: 'confirm',
        turnId: req.turnId,
        requestId,
        tool: req.tool,
        summary: req.summary,
        risk: req.risk,
        untrusted: req.untrusted,
        expiresAt: this.now() + timeoutMs,
      });
    });
  }

  /** Faux si la demande est inconnue ou déjà close. */
  answer(requestId: string, approved: boolean): boolean {
    return this.close(requestId, approved ? 'approved' : 'refused');
  }

  /** Le tour est annulé : ses demandes en attente sont refusées. */
  cancelTurn(turnId: string): void {
    for (const [requestId, p] of [...this.pending]) {
      if (p.turnId === turnId) this.close(requestId, 'refused');
    }
  }

  private close(requestId: string, outcome: ConfirmOutcome): boolean {
    const p = this.pending.get(requestId);
    if (!p) return false;
    this.pending.delete(requestId);
    clearTimeout(p.timer);
    this.emit({ kind: 'confirm_closed', turnId: p.turnId, requestId, outcome });
    p.resolve(outcome);
    return true;
  }
}
