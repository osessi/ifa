import { MOTION } from '../theme/motion';
import type { AccentPref } from '../theme/theme';
import type { OrbState, VitalsMood } from './orbState';

/**
 * The orb's look: the only place with its colours (linear RGB) and the pure rules of its
 * motion. The shader (`shaders.ts`) only reads the uniforms computed here.
 */

export type Rgb = readonly [number, number, number];
/** A direction for the eyes and the tilt, x right, y up, length ≤ 1. */
export type Vec2 = readonly [number, number];

export const toLinear = (c: number): number => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const toSrgb = (c: number): number => (c <= 0.0031308 ? c * 12.92 : 1.055 * c ** (1 / 2.4) - 0.055);

function hex(h: string): Rgb {
  const n = parseInt(h.slice(1), 16);
  return [toLinear((n >> 16) / 255), toLinear(((n >> 8) & 255) / 255), toLinear((n & 255) / 255)];
}

/** Reads a computed CSS colour (`rgb()`, `rgba()`, `color(srgb|display-p3 …)`) as linear RGB. */
export function parseCssRgb(css: string): Rgb | null {
  const rgb = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)/.exec(css);
  if (rgb) return [toLinear(+rgb[1]! / 255), toLinear(+rgb[2]! / 255), toLinear(+rgb[3]! / 255)];
  const fn = /^color\((?:srgb|display-p3)\s+([\d.]+)\s+([\d.]+)\s+([\d.]+)/.exec(css);
  if (fn) return [toLinear(+fn[1]!), toLinear(+fn[2]!), toLinear(+fn[3]!)];
  return null;
}

/** CSS colour of a linear RGB triple (for the no-WebGL fallback). */
export function toCss(c: Rgb, alpha = 1): string {
  const [r, g, b] = c.map((v) => Math.round(toSrgb(Math.min(1, Math.max(0, v))) * 255));
  return `rgb(${r} ${g} ${b} / ${alpha})`;
}

/** Sphere colours per accent (setting `ui.accent`): the nebula's two inks. */
export const ACCENT_ORB: Record<AccentPref, readonly [Rgb, Rgb]> = {
  indigo: [hex('#5b5bd6'), hex('#c39a2e')],
  // Replaced at run time by the macOS accent colour when it can be read.
  system: [hex('#0a84ff'), hex('#64d2ff')],
  brass: [hex('#c39a2e'), hex('#e6c766')],
  laterite: [hex('#e0662f'), hex('#ffb27a')],
  blue: [hex('#3b82f6'), hex('#93c5fd')],
};

/** The lighter second ink that goes with a read macOS accent colour. */
export const lighten = (c: Rgb): Rgb => [c[0] + (1 - c[0]) * 0.45, c[1] + (1 - c[1]) * 0.45, c[2] + (1 - c[2]) * 0.45];

/** Setting `orb.eyes`: original almonds with pupils, soft almonds (the default when never chosen), vertical pills. */
export const EYES = ['almond', 'soft', 'pills'] as const;
export type EyeStyle = (typeof EYES)[number];
export const ORB_EYES_KEY = 'orb.eyes';
export const DEFAULT_EYES: EyeStyle = 'soft';
export const eyesPref = (v: unknown): EyeStyle => (EYES.includes(v as EyeStyle) ? (v as EyeStyle) : DEFAULT_EYES);

/** Setting `orb.rest`: slow breathing at rest (default) or still with an occasional blink. */
export type RestPref = 'breathe' | 'still';
export const ORB_REST_KEY = 'orb.rest';
export const restPref = (v: unknown): RestPref => (v === 'still' ? 'still' : 'breathe');

const NEUTRAL: Rgb = [1, 1, 1];
const BLUE = hex('#4aa3ff');
const VIOLET = hex('#a477ff');
const AMBER = hex('#ffb030');
const RED = hex('#ff4a4a');
const BRASS = hex('#e6b84a');
/** The agumaga beads of a consultation. */
export const BEAD = hex('#d9a441');
/** Dark of the pupils and of the Du marks. */
export const PUPIL = hex('#07070b');

/** What a state asks of the orb; `stepToward` glides the uniforms there. */
export interface OrbTarget {
  /** Inner flow speed and brightness, 0..1. */
  energy: number;
  /** Living contour (follows the voice level), 0 = calm round contour. */
  wob: number;
  /** State tone: iris ring, and a slight tint of the rim and glow. */
  tone: Rgb;
  toneAmt: number;
  /** Coloured iris ring around the pupils. */
  iris: number;
  /** Four Du-like marks turning in the iris, and their speed (rad/s). */
  marks: number;
  markSpeed: number;
  /** Lids: 1 open, 0 closed. */
  open: number;
  /** Smiling lower lids. */
  squint: number;
  /** Where the state looks (y up); `null` follows the cursor. */
  look: Vec2 | null;
  /** Darkening (offline) and saturation (error, offline). */
  dim: number;
  sat: number;
  /** The agumaga beads orbiting (consultation). */
  beads: number;
  /** Short arcs of the state's colour racing round the sphere (acting). */
  sparks: number;
}

const REST: OrbTarget = {
  energy: 0,
  wob: 0,
  tone: NEUTRAL,
  toneAmt: 0,
  iris: 0,
  marks: 0,
  markSpeed: 0,
  open: 1,
  squint: 0,
  look: null,
  dim: 0,
  sat: 1,
  beads: 0,
  sparks: 0,
};

const THINKING: OrbTarget = {
  ...REST,
  energy: 0.75,
  wob: 1,
  tone: AMBER,
  toneAmt: 1,
  iris: 1,
  marks: 1,
  markSpeed: 2.2,
  look: [0.3, 0.8],
};

export const LOOKS: Record<OrbState, OrbTarget> = {
  sleeping: REST,
  listening: { ...REST, energy: 0.45, wob: 1, tone: BLUE, toneAmt: 1, iris: 1 },
  speaking: { ...REST, energy: 0.55, wob: 1, tone: VIOLET, toneAmt: 1, iris: 1, squint: 0.22 },
  thinking: THINKING,
  consulting: { ...THINKING, beads: 1 },
  acting: {
    ...REST,
    energy: 0.5,
    wob: 1,
    tone: RED,
    toneAmt: 1,
    iris: 1,
    marks: 1,
    markSpeed: 1.4,
    squint: 0.15,
    look: [1, -0.2],
    sparks: 1,
  },
  // The eyes look toward the confirmation card (`lookAt`).
  confirming: { ...REST, energy: 0.35, wob: 0.5, tone: BRASS, toneAmt: 0.8, iris: 1 },
  error: { ...REST, tone: RED, toneAmt: 0.7, open: 0.35, sat: 0.35 },
  offline: { ...REST, open: 0, dim: 0.55, sat: 0.15 },
};

const WARM = hex('#ff7a3d');

/**
 * The machine's mood (`orb-vitals`), shown only at rest: a busy processor quickens the inner flow and
 * squints the eyes, heat warms the rim, a nearly empty battery half-closes the lids. It never adds a
 * frame of its own: the resting orb keeps its frame rate (none when still).
 */
export function withMood(target: OrbTarget, state: OrbState, mood: VitalsMood): OrbTarget {
  if (state !== 'sleeping') return target;
  switch (mood) {
    case 'busy':
      return { ...target, energy: 0.35, squint: 0.35 };
    case 'hot':
      return { ...target, tone: WARM, toneAmt: 0.6 };
    case 'sleepy':
      return { ...target, open: 0.5 };
    case 'calm':
      return target;
  }
}

/** Where the eyes look: the state's own direction, the card while confirming, else the cursor. */
export function lookAt(state: OrbState, cursor: Vec2, gaze: Vec2 | null): Vec2 {
  if (state === 'confirming') return gaze ?? [0, -0.7];
  return LOOKS[state].look ?? cursor;
}

/** Look direction toward a point `dx, dy` (logical px, y down) from the orb's centre. */
export function lookToward(dx: number, dy: number): Vec2 {
  const d = Math.hypot(dx, dy);
  if (d < 1) return [0, 0];
  const k = Math.min(1, d / 320);
  return [(dx / d) * k, (-dy / d) * k];
}

/**
 * Voice level driving the living contour: the real level (`fresh`) while listening or
 * speaking, a gentle made-up one while thinking or acting, none at rest.
 */
export function voiceTarget(state: OrbState, level: number, fresh: boolean, t: number): number {
  const syllables = Math.abs(Math.sin(t * 8.3)) * Math.abs(Math.sin(t * 2.7 + 1.1));
  switch (state) {
    case 'listening':
      return fresh ? level : 0.3 + 0.4 * syllables;
    case 'speaking':
      return fresh ? level : 0.35 + 0.5 * syllables;
    case 'thinking':
    case 'consulting':
      return 0.25 + 0.1 * Math.sin(t * 2.1);
    case 'acting':
      return 0.2;
    case 'confirming':
      return 0.1;
    default:
      return 0;
  }
}

/** Uniform values the shader reads (the glided state). */
export interface OrbUniforms extends Omit<OrbTarget, 'look' | 'tone'> {
  tone: [number, number, number];
  look: [number, number];
}

export function initialUniforms(): OrbUniforms {
  const { look: _look, tone, ...rest } = REST;
  return { ...rest, tone: [...tone], look: [0, 0] };
}

/** Time constant of every glide: a state change settles (< 0.3 %) within `MOTION.orb`. */
const TAU_MS = MOTION.orb / 6;
const EPS = 0.004;
const SCALARS = ['energy', 'wob', 'toneAmt', 'iris', 'marks', 'markSpeed', 'open', 'squint', 'dim', 'sat', 'beads', 'sparks'] as const;

/** Glides `cur` toward `target` (and the eyes toward `look`) over `dtMs`; frame-rate independent. */
export function stepToward(cur: OrbUniforms, target: OrbTarget, look: Vec2, dtMs: number): OrbUniforms {
  const k = 1 - Math.exp(-Math.max(0, dtMs) / TAU_MS);
  const next = { ...cur, tone: [...cur.tone] as [number, number, number], look: [...cur.look] as [number, number] };
  for (const key of SCALARS) next[key] = cur[key] + (target[key] - cur[key]) * k;
  for (let i = 0; i < 3; i++) next.tone[i] = cur.tone[i]! + (target.tone[i]! - cur.tone[i]!) * k;
  for (let i = 0; i < 2; i++) next.look[i] = cur.look[i]! + (look[i]! - cur.look[i]!) * k;
  return next;
}

/** True once a glide has nothing visible left to do. */
export function isSettled(cur: OrbUniforms, target: OrbTarget, look: Vec2): boolean {
  return (
    SCALARS.every((key) => Math.abs(target[key] - cur[key]) < EPS) &&
    cur.tone.every((c, i) => Math.abs(target.tone[i]! - c) < EPS) &&
    cur.look.every((c, i) => Math.abs(look[i]! - c) < EPS)
  );
}

/** Snaps the uniforms to the target (reduced motion). */
export function snapTo(target: OrbTarget, look: Vec2): OrbUniforms {
  const { look: _look, tone, ...rest } = target;
  return { ...rest, tone: [...tone], look: [look[0], look[1]] };
}

/** States that animate continuously; the others render only when something changes. */
export function isAnimated(state: OrbState, reduced: boolean): boolean {
  if (reduced) return false;
  return state !== 'sleeping' && state !== 'error' && state !== 'offline';
}

/** Delay before the next blink. */
export const nextBlinkMs = (rng: () => number): number => 3500 + rng() * 5500;
export const BLINK_MS = 180;
/** A click on the orb: happy eyes ^ ^ with a small bounce. */
export const HAPPY_MS = 1300;
/** A press released within this delay, the window unmoved, is a click. */
export const CLICK_MS = 350;
export const isClick = (downAt: number, upAt: number, moved: boolean): boolean =>
  !moved && upAt - downAt < CLICK_MS;
/** The error state's single shake. */
export const SHAKE_MS = 300;

/** Rendering quality: full on Apple silicon, lighter on Intel integrated graphics. */
export type OrbTier = 'low' | 'high';
export const orbTier = (appleSilicon: boolean): OrbTier => (appleSilicon ? 'high' : 'low');
/** Frame-rate cap while animating. */
export const fpsCap = (tier: OrbTier): 30 | 60 => (tier === 'high' ? 60 : 30);
/** Frame-rate cap of glides, blinks and happy eyes in a still state: the cursor itself comes at 30 Hz at most. */
export const GLIDE_FPS = 30;
/** Frame-rate cap of the slow breathing at rest. */
export const REST_FPS = 20;

/**
 * Continuous frame rate of a state (0: frames only while something glides, blinks, is happy or
 * shakes). Only the resting orb breathes; every other still state renders nothing.
 */
export function frameCap(state: OrbState, reduced: boolean, rest: RestPref, tier: OrbTier): number {
  if (isAnimated(state, reduced)) return fpsCap(tier);
  return !reduced && state === 'sleeping' && rest === 'breathe' ? REST_FPS : 0;
}

/** Tier step-down: half of the last `STEP_DOWN_WINDOW` chained frames late. */
export const STEP_DOWN_WINDOW = 120;

/** True when the recent frames (true = late) say this machine cannot hold its frame rate. */
export function shouldStepDown(late: readonly boolean[]): boolean {
  return late.length >= STEP_DOWN_WINDOW && late.filter(Boolean).length * 2 >= late.length;
}

/** The dev-only frame-time overlay (`?view=orb&bench=1`), never in production. */
export const benchEnabled = (search: string, dev: boolean): boolean =>
  dev && new URLSearchParams(search).get('bench') === '1';
