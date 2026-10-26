import { describe, expect, it } from 'vitest';
import type { VoiceEvent } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import {
  INITIAL_VOICE_VIEW,
  createVoiceStore,
  notHeardText,
  orbStateWithVoice,
  reduceVoice,
  type VoiceView,
} from './voiceStore';

const state = (s: Extract<VoiceEvent, { kind: 'state' }>['state'], reason?: 'notEnrolled' | 'micUnavailable' | 'modelsMissing'): VoiceEvent =>
  reason ? { kind: 'state', state: s, reason } : { kind: 'state', state: s };

const run = (events: VoiceEvent[]): VoiceView => events.reduce(reduceVoice, INITIAL_VOICE_VIEW);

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

describe('reduceVoice: commands', () => {
  it('a command, a rejected voice, errors and stop requests change nothing on the orb', () => {
    const before = run([state('verifying')]);
    for (const e of [
      { kind: 'utterance', text: 'ouvre mes documents', lang: 'fr', score: 0.8 },
      { kind: 'rejected', score: 0.41 },
      { kind: 'error', message: 'erreur audio : x' },
      { kind: 'stopRequested' },
      { kind: 'awaitingCommand' },
    ] as VoiceEvent[]) {
      expect(reduceVoice(before, e)).toBe(before);
    }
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
  it('notifies subscribers of visible changes only', () => {
    const store = createVoiceStore();
    const seen: VoiceView[] = [];
    const unsubscribe = store.subscribe((v) => seen.push(v));
    store.dispatch(state('listening'));
    expect(store.get().orb).toBe('listening');
    store.dispatch({ kind: 'utterance', text: 'bonjour', lang: 'fr', score: 0.9 });
    expect(seen).toHaveLength(1);
    unsubscribe();
    store.dispatch(state('idle'));
    expect(seen).toHaveLength(1);
  });
});

describe('reduceVoice: level', () => {
  it('a level event changes nothing in the view', () => {
    const view = run([state('listening')]);
    expect(reduceVoice(view, { kind: 'level', level: 0.6 })).toBe(view);
  });
});

describe('notHeardText', () => {
  it('says why for each reason, in French', () => {
    expect(notHeardText('voice')).toBe(fr.voice.notHeard.voice);
    expect(notHeardText('silence')).toBe(fr.voice.notHeard.silence);
    expect(notHeardText('nope' as never)).toBe(fr.voice.notHeard.empty);
  });
});
