import { LOOKS, type OrbTarget, type Rgb, type Vec2 } from './look';

/**
 * A file given to the orb. While a file is dragged anywhere the orb wakes, opens its mouth a
 * little and its eyes follow the file; over the orb it leans toward it with its mouth wide; on
 * the drop it gulps the file (squash, chew, a small shiver) and its eyes go happy; a refused file
 * gets a head shake. The choreography (phase timings, mouth openings, easings, the squeeze
 * keyframes of the gulp and the chew) is ported from Coucou `UploadSequenceEngine.swift` and
 * `FileDropView.swift` (MIT, © 2026 Louis Raillé), redrawn as targets of Ifa's own sphere.
 */

export type DropPhase = 'idle' | 'open' | 'hover' | 'accepted' | 'refused';

/** What a drag event does to the phase (`started` / `ended` from the core's watch; the rest from the orb's window). */
export type DropSignal = 'started' | 'ended' | 'hover' | 'leave' | 'accepted' | 'refused';

export function nextDropPhase(cur: DropPhase, signal: DropSignal): DropPhase {
  switch (signal) {
    case 'started':
      return cur === 'hover' ? cur : 'open';
    case 'ended':
      return cur === 'open' || cur === 'hover' ? 'idle' : cur;
    case 'hover':
      return 'hover';
    case 'leave':
      return cur === 'hover' ? 'open' : cur;
    default:
      return signal;
  }
}

// Easings and helpers (Coucou `usEOut`, `usEIn`, `usEInOut`, `usEBack`, `usSeg`, `usLerp`).
const eOut = (t: number) => 1 - (1 - t) ** 3;
const eIn = (t: number) => t * t * t;
const eInOut = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - (-2 * t + 2) ** 3 / 2);
const eBack = (t: number) => 1 + 2.70158 * (t - 1) ** 3 + 1.70158 * (t - 1) ** 2;
const seg = (t: number, a: number, b: number) => Math.max(0, Math.min(1, (t - a) / (b - a)));
const lerp = (a: number, b: number, t: number) => a + (b - a) * t;

/** Gulp timeline, ms from the drop (Coucou's T_DROP → T_CHEW_END). */
export const SUCK_START = 80;
export const SUCK_END = 380;
const CLOSE_END = 470;
const CHEW1 = 650;
export const GULP_MS = 930;
/** After the gulp: content eyes, then back to rest. */
export const ACCEPTED_MS = GULP_MS + 900;
export const REFUSED_MS = 700;
/** Entry swell (Coucou's morph, 0.38 s with an overshoot). */
const ENTER_MS = 380;
/** Mouth openings, as Coucou's MOUTH_AJAR / MOUTH_OPEN / MOUTH_MAX over MOUTH_MAX. */
const AJAR = 0.4;
const OPEN = 0.84;

/** The squash (sx, sy) of the gulp at `t` ms after the drop. */
function gulpSquash(t: number): [number, number] {
  if (t < SUCK_START) {
    const k = eOut(seg(t, 0, SUCK_START));
    return [lerp(1, 1.06, k), lerp(1, 0.92, k)];
  }
  if (t < SUCK_END) {
    const k = eInOut(seg(t, SUCK_START, SUCK_END));
    return [lerp(1.06, 0.97, k), lerp(0.92, 1.06, k)];
  }
  if (t < CHEW1) {
    const [t1, t2] = [SUCK_END + 70, SUCK_END + 200];
    if (t <= t1) return [lerp(0.97, 1.14, eOut(seg(t, SUCK_END, t1))), lerp(1.06, 0.82, eOut(seg(t, SUCK_END, t1)))];
    if (t <= t2) return [lerp(1.14, 0.95, eOut(seg(t, t1, t2))), lerp(0.82, 1.1, eOut(seg(t, t1, t2)))];
    return [lerp(0.95, 1, eInOut(seg(t, t2, CHEW1))), lerp(1.1, 1, eInOut(seg(t, t2, CHEW1)))];
  }
  if (t < GULP_MS) {
    // Two small chews of 140 ms.
    const k = ((t - CHEW1) % 140) / 140;
    return [1 + 0.03 * Math.sin(Math.PI * k), 1 - 0.05 * Math.sin(Math.PI * k)];
  }
  return [1, 1];
}

const BRASS: Rgb = LOOKS.confirming.tone;
const RED: Rgb = LOOKS.error.tone;

export interface DropLook {
  /** Overrides of the orb's own target (`null`: the state's look as it is; no `look`: the eyes follow the pointer). */
  target: Partial<OrbTarget> | null;
  /** Uniform swell and the squash (sx, sy) of the gulp. */
  scale: number;
  squash: readonly [number, number];
  /** Mouth opening 0..1. */
  mouth: number;
  /** Where the sphere leans (view units, y up) and a sideways shake. */
  shift: readonly [number, number];
  /** Happy eyes ^ ^ (0..1). */
  happy: number;
  /** Still moving: the orb keeps asking for frames. */
  active: boolean;
}

export const NO_DROP: DropLook = { target: null, scale: 1, squash: [1, 1], mouth: 0, shift: [0, 0], happy: 0, active: false };

/**
 * The orb's drop look `t` ms into `phase`; `toward` is where the dragged file is (the cursor's
 * look direction, y up). With reduced motion: still poses, no lean, no squash (the page fades).
 */
export function dropLook(phase: DropPhase, t: number, reduced: boolean, toward: Vec2 = [0, 0]): DropLook {
  const awake = { energy: 0.35, wob: 0.6, tone: BRASS, toneAmt: 0.7, iris: 1, open: 1, squint: 0 };
  const lean = (k: number): [number, number] => (reduced ? [0, 0] : [toward[0] * k, toward[1] * k]);
  switch (phase) {
    case 'open': {
      // A file somewhere on screen: the orb wakes, mouth ajar, eyes on the file.
      const k = reduced ? 1 : eBack(seg(t, 0, ENTER_MS));
      return { ...NO_DROP, target: awake, scale: lerp(1, 1.03, k), mouth: AJAR * Math.min(1, k), shift: lean(0.03), active: !reduced && t < ENTER_MS };
    }
    case 'hover': {
      // Over the orb: it swells and leans in, mouth wide.
      const k = reduced ? 1 : eBack(seg(t, 0, ENTER_MS));
      return {
        ...NO_DROP,
        target: { ...awake, energy: 0.55, toneAmt: 1 },
        scale: lerp(1.03, 1.08, k),
        mouth: lerp(AJAR, OPEN, Math.min(1, k)),
        shift: lean(0.06),
        active: !reduced && t < ENTER_MS,
      };
    }
    case 'accepted': {
      if (t >= ACCEPTED_MS) return NO_DROP;
      // Gulped: mouth at its widest while the file goes in, closed, a chew, a shiver, happy eyes.
      const mouth = t < SUCK_END ? 1 : Math.max(0, lerp(1, 0, eIn(seg(t, SUCK_END, CLOSE_END))));
      const shiver = !reduced && t > CHEW1 && t < GULP_MS + 250 ? Math.sin(t * 0.32) * 0.008 * (1 - seg(t, CHEW1, GULP_MS + 250)) : 0;
      const happy = t < CLOSE_END ? 0 : Math.min(1, (t - CLOSE_END) / 120, (ACCEPTED_MS - t) / 220);
      return {
        ...NO_DROP,
        target: { ...awake, energy: 0.45, look: [0, 0] },
        scale: reduced ? 1 : lerp(1.08, 1, eInOut(seg(t, 0, GULP_MS))),
        squash: reduced ? [1, 1] : gulpSquash(t),
        mouth: reduced ? 0 : mouth,
        shift: [shiver, 0],
        happy: reduced ? (t < ACCEPTED_MS - 220 ? 1 : 0) : happy,
        // Frames until it is over, so the pose clears even when it does not move.
        active: true,
      };
    }
    case 'refused': {
      if (t >= REFUSED_MS) return NO_DROP;
      // Not taken: the mouth shuts, a short head shake, the tone of an error.
      const k = t / REFUSED_MS;
      return {
        ...NO_DROP,
        target: { tone: RED, toneAmt: 0.7, iris: 1, open: 0.6 },
        shift: [reduced ? 0 : Math.sin(k * Math.PI * 6) * 0.045 * (1 - k), 0],
        active: true,
      };
    }
    default:
      return NO_DROP;
  }
}
