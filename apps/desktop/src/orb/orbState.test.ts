import { describe, expect, it } from 'vitest';
import { ANIMATED_STATES, orbStateFromBrain } from './orbState';

describe('orbStateFromBrain', () => {
  it('maps starting to offline', () => {
    expect(orbStateFromBrain({ kind: 'starting' }, 'sleeping')).toBe('offline');
  });

  it('maps restarting to offline', () => {
    expect(orbStateFromBrain({ kind: 'restarting', attempt: 1, delayMs: 500 }, 'thinking')).toBe(
      'offline',
    );
  });

  it('maps failed to error', () => {
    expect(orbStateFromBrain({ kind: 'failed', message: 'boom' }, 'sleeping')).toBe('error');
  });

  it('maps ready to sleeping when coming from offline or error', () => {
    expect(orbStateFromBrain({ kind: 'ready' }, 'offline')).toBe('sleeping');
    expect(orbStateFromBrain({ kind: 'ready' }, 'error')).toBe('sleeping');
  });

  it('keeps the current state on ready otherwise', () => {
    expect(orbStateFromBrain({ kind: 'ready' }, 'thinking')).toBe('thinking');
    expect(orbStateFromBrain({ kind: 'ready' }, 'sleeping')).toBe('sleeping');
  });
});

describe('ANIMATED_STATES', () => {
  it('excludes sleeping, offline and error so they render on demand', () => {
    for (const s of ['sleeping', 'offline', 'error'] as const) expect(ANIMATED_STATES.has(s)).toBe(false);
  });
});
