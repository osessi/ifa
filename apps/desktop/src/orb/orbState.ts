import type { BrainStatus } from '@ifa/protocol';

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
