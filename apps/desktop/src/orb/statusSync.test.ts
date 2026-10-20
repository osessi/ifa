import { describe, expect, it } from 'vitest';
import type { BrainStatus } from '@ifa/protocol';
import { createStatusSync } from './statusSync';

const ready: BrainStatus = { kind: 'ready' };
const starting: BrainStatus = { kind: 'starting' };

describe('createStatusSync', () => {
  it('applies the poll when no event has arrived', () => {
    const seen: BrainStatus[] = [];
    createStatusSync((s) => seen.push(s)).onPoll(starting);
    expect(seen).toEqual([starting]);
  });

  it('ignores a late poll reply once an event has arrived', () => {
    const seen: BrainStatus[] = [];
    const sync = createStatusSync((s) => seen.push(s));
    sync.onEvent(ready);
    sync.onPoll(starting);
    expect(seen).toEqual([ready]);
  });
});
