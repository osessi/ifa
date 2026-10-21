import type { BrainStatus } from '@ifa/protocol';
import type { AgentUiState } from '../agent/agentStore';

/** Orb states (spec §12). */
export type OrbState =
  | 'sleeping'
  | 'listening'
  | 'thinking'
  | 'acting'
  | 'confirming'
  | 'speaking'
  | 'error'
  | 'offline';

/** States where the orb animates continuously; the others render on demand. */
export const ANIMATED_STATES: ReadonlySet<OrbState> = new Set([
  'listening',
  'thinking',
  'acting',
  'confirming',
  'speaking',
]);

/** Derives the orb state from a brain status change. */
export function orbStateFromBrain(status: BrainStatus, current: OrbState): OrbState {
  switch (status.kind) {
    case 'starting':
    case 'restarting':
      return 'offline';
    case 'failed':
      return 'error';
    case 'ready':
      return current === 'offline' || current === 'error' ? 'sleeping' : current;
  }
}

/**
 * État de l'orbe d'après le cerveau et le tour de l'agent. Un cerveau non prêt l'emporte
 * (`offline`, ou `error` s'il a échoué) ; une carte de confirmation ouverte garde `confirming`,
 * a screen session keeps `acting`.
 * L'erreur d'un tour dure 4 s (l'interface envoie ensuite `ui:error_expired`). Au repos, les
 * états de la voix (`listening`, `speaking`) restent.
 */
export function orbStateFromAgent(ui: AgentUiState, current: OrbState): OrbState {
  if (ui.brain !== 'ready') return ui.brain === 'failed' ? 'error' : 'offline';
  if (ui.confirm) return 'confirming';
  // Ifa controls the screen until the session ends.
  if (ui.screen.session !== 'off') return 'acting';
  switch (ui.phase) {
    case 'routing':
    case 'thinking':
      return 'thinking';
    case 'acting':
      return 'acting';
    case 'confirming':
      return 'confirming';
    case 'error':
      return 'error';
    case 'done':
      return 'sleeping';
    case 'idle':
      return current === 'listening' || current === 'speaking' ? current : 'sleeping';
  }
}
