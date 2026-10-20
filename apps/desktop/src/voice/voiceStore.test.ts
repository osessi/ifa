import { describe, expect, it } from 'vitest';
import type { VoiceEvent } from '@ifa/protocol';
import {
  BUBBLE_MS,
  INITIAL_VOICE_VIEW,
  createVoiceStore,
  orbStateWithVoice,
  reduceVoice,
  type VoiceView,
} from './voiceStore';

const state = (s: Extract<VoiceEvent, { kind: 'state' }>['state'], reason?: 'notEnrolled' | 'micUnavailable' | 'modelsMissing'): VoiceEvent =>
  reason ? { kind: 'state', state: s, reason } : { kind: 'state', state: s };

const run = (events: VoiceEvent[], now = 0): VoiceView =>
  events.reduce((view, e) => reduceVoice(view, e, now), INITIAL_VOICE_VIEW);

describe('reduceVoice: orb state', () => {
  it('listens while a segment is captured or the voiceprint is checked', () => {
    expect(run([state('listening')]).orb).toBe('listening');
    expect(run([state('verifying')]).orb).toBe('listening');
  });

  it('thinks while transcribing and speaks while Ifa speaks', () => {
    expect(run([state('transcribing')]).orb).toBe('thinking');
    expect(run([state('speaking')]).orb).toBe('speaking');
  });

  it('leaves the orb to the brain status when idle or disabled', () => {
    expect(run([state('speaking'), state('idle')]).orb).toBeNull();
    expect(run([state('listening'), state('disabled', 'notEnrolled')]).orb).toBeNull();
  });
});

describe('reduceVoice: bubble', () => {
  it('shows the owner command for 5 s', () => {
    const view = run([{ kind: 'utterance', text: 'ouvre mes documents', lang: 'fr', score: 0.8 }], 1000);
    expect(view.bubble).toEqual({ text: 'ouvre mes documents', expiresAt: 1000 + BUBBLE_MS });
    expect(BUBBLE_MS).toBe(5000);
  });

  it('a rejected voice shows nothing at all', () => {
    const before = run([state('verifying')]);
    const after = reduceVoice(before, { kind: 'rejected', score: 0.41 }, 0);
    expect(after).toBe(before);
    expect(after.bubble).toBeNull();
  });

  it('errors and stop requests never show a bubble', () => {
    const view = run([
      { kind: 'error', message: 'erreur audio : x' },
      { kind: 'stopRequested' },
      { kind: 'awaitingCommand' },
    ]);
    expect(view.bubble).toBeNull();
  });

  it('a new command replaces the previous bubble', () => {
    const view = run([
      { kind: 'utterance', text: 'un', lang: 'fr', score: 0.8 },
      { kind: 'utterance', text: 'deux', lang: 'fr', score: 0.8 },
    ]);
    expect(view.bubble?.text).toBe('deux');
  });
});

describe('reduceVoice: tooltip', () => {
  it('a missing or refused microphone says so', () => {
    expect(run([state('disabled', 'micUnavailable')]).tooltip).toBe('micro indisponible');
  });

  it('other disabled reasons have their own text, and leaving disabled clears it', () => {
    expect(run([state('disabled', 'modelsMissing')]).tooltip).not.toBeNull();
    expect(run([state('disabled', 'notEnrolled')]).tooltip).not.toBeNull();
    expect(run([state('disabled', 'micUnavailable'), state('idle')]).tooltip).toBeNull();
  });
});

describe('orbStateWithVoice', () => {
  it('voice activity shows over a ready brain', () => {
    expect(orbStateWithVoice('sleeping', 'listening')).toBe('listening');
    expect(orbStateWithVoice('sleeping', null)).toBe('sleeping');
  });

  it('a starting or failed brain wins over the voice', () => {
    expect(orbStateWithVoice('offline', 'speaking')).toBe('offline');
    expect(orbStateWithVoice('error', 'listening')).toBe('error');
  });
});

describe('createVoiceStore', () => {
  it('notifies subscribers and expires the bubble', () => {
    let now = 0;
    const store = createVoiceStore(() => now);
    const seen: VoiceView[] = [];
    const unsubscribe = store.subscribe((v) => seen.push(v));
    store.dispatch({ kind: 'utterance', text: 'bonjour', lang: 'fr', score: 0.9 });
    expect(store.get().bubble?.text).toBe('bonjour');
    now = BUBBLE_MS - 1;
    store.expire();
    expect(store.get().bubble?.text).toBe('bonjour');
    now = BUBBLE_MS;
    store.expire();
    expect(store.get().bubble).toBeNull();
    expect(seen).toHaveLength(2);
    unsubscribe();
    store.dispatch(state('listening'));
    expect(seen).toHaveLength(2);
  });

  it('a rejected voice does not notify', () => {
    const store = createVoiceStore(() => 0);
    let calls = 0;
    store.subscribe(() => calls++);
    store.dispatch({ kind: 'rejected', score: 0.2 });
    expect(calls).toBe(0);
  });
});
