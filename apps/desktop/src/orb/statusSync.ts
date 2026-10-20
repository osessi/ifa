import type { BrainStatus } from '@ifa/protocol';

/**
 * Merges the live `brain-status` events with the one-shot `brain_status` poll.
 * The poll only covers statuses emitted before we listened: once any event has
 * arrived, a slower poll reply is stale and must not overwrite it.
 */
export function createStatusSync(apply: (s: BrainStatus) => void) {
  let eventSeen = false;
  return {
    onEvent(s: BrainStatus) {
      eventSeen = true;
      apply(s);
    },
    onPoll(s: BrainStatus) {
      if (!eventSeen) apply(s);
    },
  };
}
