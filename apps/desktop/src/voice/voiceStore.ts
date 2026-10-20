import type { VoiceDisabledReason, VoiceEvent, VoiceStateName } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import type { OrbState } from '../orb/orbState';

/** How long the transcription bubble stays next to the orb. */
export const BUBBLE_MS = 5000;

/** What the voice adds to the orb window. */
export interface VoiceView {
  /** Orb state driven by the voice, or `null` to show the brain-derived state. */
  orb: OrbState | null;
  /** Last owner command, shown until `expiresAt` (ms, same clock as `now`). */
  bubble: { text: string; expiresAt: number } | null;
  /** Why the voice is off, shown as the orb tooltip. */
  tooltip: string | null;
}

export const INITIAL_VOICE_VIEW: VoiceView = { orb: null, bubble: null, tooltip: null };

const ORB_BY_STATE: Record<VoiceStateName, OrbState | null> = {
  disabled: null,
  idle: null,
  listening: 'listening',
  verifying: 'listening',
  transcribing: 'thinking',
  speaking: 'speaking',
};

const TOOLTIP_BY_REASON: Record<VoiceDisabledReason, string> = fr.voice.disabled;

/**
 * Applies a `voice-event` to the view. Returns the same object when nothing visible changes:
 * a rejected voice in particular shows nothing at all (it never carries text anyway).
 */
export function reduceVoice(view: VoiceView, event: VoiceEvent, now: number): VoiceView {
  switch (event.kind) {
    case 'state': {
      const orb = ORB_BY_STATE[event.state];
      const tooltip = event.state === 'disabled' && event.reason ? TOOLTIP_BY_REASON[event.reason] : null;
      if (orb === view.orb && tooltip === view.tooltip) return view;
      return { ...view, orb, tooltip };
    }
    case 'utterance':
      return { ...view, bubble: { text: event.text, expiresAt: now + BUBBLE_MS } };
    case 'rejected':
    case 'awaitingCommand':
    case 'stopRequested':
    case 'error':
      return view;
  }
}

/** A starting or failed brain wins; otherwise voice activity shows over the resting orb. */
export function orbStateWithVoice(brain: OrbState, voice: OrbState | null): OrbState {
  if (brain === 'offline' || brain === 'error') return brain;
  return voice ?? brain;
}

/** Tiny observable store around `reduceVoice`; `now` is injectable for tests. */
export function createVoiceStore(now: () => number = Date.now) {
  let view = INITIAL_VOICE_VIEW;
  const listeners = new Set<(v: VoiceView) => void>();
  const set = (next: VoiceView) => {
    if (next === view) return;
    view = next;
    for (const l of listeners) l(view);
  };
  return {
    get: () => view,
    dispatch(event: VoiceEvent) {
      set(reduceVoice(view, event, now()));
    },
    /** Hides the bubble once its time is up. */
    expire() {
      if (view.bubble && now() >= view.bubble.expiresAt) set({ ...view, bubble: null });
    },
    subscribe(listener: (v: VoiceView) => void): () => void {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}
