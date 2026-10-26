import type { VoiceDisabledReason, VoiceEvent, VoiceNotHeardReason, VoiceStateName } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import type { OrbState } from '../orb/orbState';

/**
 * What the voice adds to the orb window. The transcribed command is not shown here: it goes to
 * the agent bubble, where the answer follows it.
 */
export interface VoiceView {
  /** Orb state driven by the voice, or `null` to show the brain-derived state. */
  orb: OrbState | null;
  /** Why the voice is off, shown as the orb tooltip. */
  tooltip: string | null;
}

export const INITIAL_VOICE_VIEW: VoiceView = { orb: null, tooltip: null };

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
export function reduceVoice(view: VoiceView, event: VoiceEvent): VoiceView {
  switch (event.kind) {
    case 'state': {
      const orb = ORB_BY_STATE[event.state];
      const tooltip = event.state === 'disabled' && event.reason ? TOOLTIP_BY_REASON[event.reason] : null;
      if (orb === view.orb && tooltip === view.tooltip) return view;
      return { ...view, orb, tooltip };
    }
    case 'utterance':
    case 'unverifiedAnswer':
    case 'rejected':
    case 'awaitingCommand':
    case 'stopRequested':
    case 'error':
    case 'commandAccepted':
    // Shown as a short notice by the orb window itself (App), and as a hint in the bubble.
    case 'notHeard':
    // The level goes straight to the orb's render loop, never through React state.
    case 'level':
      return view;
  }
}

/** What the orb and the bubble say when Ifa listened for a command and none came. */
export function notHeardText(reason: VoiceNotHeardReason): string {
  const texts: Record<VoiceNotHeardReason, string> = fr.voice.notHeard;
  return Object.hasOwn(texts, reason) ? texts[reason] : fr.voice.notHeard.empty;
}

/** A starting or failed brain wins; otherwise voice activity shows over the resting orb. */
export function orbStateWithVoice(brain: OrbState, voice: OrbState | null): OrbState {
  if (brain === 'offline' || brain === 'error') return brain;
  return voice ?? brain;
}

/** Tiny observable store around `reduceVoice`. */
export function createVoiceStore() {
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
      set(reduceVoice(view, event));
    },
    subscribe(listener: (v: VoiceView) => void): () => void {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}
