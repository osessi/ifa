import type { OrbState } from './orbState';

/** Provisional palette and motion per state (the orb's own palette; replaced by the step 10 orb). */
export const LOOK: Record<OrbState, { color: string; speed: number; amplitude: number }> = {
  sleeping: { color: '#6f7fb8', speed: 0, amplitude: 0 },
  listening: { color: '#4fc3c9', speed: 1.5, amplitude: 0.04 },
  thinking: { color: '#a78bfa', speed: 3, amplitude: 0.03 },
  acting: { color: '#60a5fa', speed: 4, amplitude: 0.05 },
  confirming: { color: '#fbbf24', speed: 2.5, amplitude: 0.06 },
  speaking: { color: '#4ade80', speed: 5, amplitude: 0.07 },
  error: { color: '#f87171', speed: 0, amplitude: 0 },
  offline: { color: '#6b7280', speed: 0, amplitude: 0 },
};

/** Colour of the provisional eyes. */
export const EYE_COLOR = '#10131f';
