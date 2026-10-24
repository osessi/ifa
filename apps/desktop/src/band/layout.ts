import type { BandState } from './fsm';

/** The screen's notch as the core measured it (`band_fit`). */
export interface NotchSize {
  width: number;
  height: number;
}

/** Concave fillets where the band meets the screen's top edge, on each side. */
export const SHOULDER = 8;
/** Room for the band's content on each side of a wrapped notch. */
export const WING = 92;

/** States that live in one row (beside the notch when there is one); the others are cards below it. */
export const COMPACT: readonly BandState[] = ['dictation', 'meeting'];

const BODY: Record<Exclude<BandState, 'hidden'>, readonly [number, number]> = {
  dictation: [220, 34],
  meeting: [220, 34],
  drop: [260, 44],
  call: [360, 64],
  proposal: [400, 72],
  update: [400, 72],
  notice: [320, 40],
};

/** The band window's size for `state` (0 × 0: hidden), wrapping `notch` when given. */
export function bandSize(state: BandState, notch: NotchSize | null): { width: number; height: number } {
  if (state === 'hidden') return { width: 0, height: 0 };
  const [w, h] = BODY[state];
  if (!notch) return { width: w + 2 * SHOULDER, height: h };
  const around = notch.width + 2 * WING;
  if (COMPACT.includes(state)) return { width: around + 2 * SHOULDER, height: Math.max(notch.height, h - 4) };
  return { width: Math.max(w, around) + 2 * SHOULDER, height: notch.height + h };
}

/** Ifa's seven seed bars: a symmetric chain, the middle one tallest (brass in the CSS). */
const CHAIN = [0.5, 0.72, 0.9, 1, 0.9, 0.72, 0.5] as const;
export const BAR_MIN = 3;
export const BAR_MAX = 16;

/** Bar heights (px) for a voice level 0..1: dots at rest, a capsule chain with the voice. */
export function levelBars(level: number): number[] {
  const v = Math.min(1, Math.max(0, Number.isFinite(level) ? level : 0) * 1.6);
  return CHAIN.map((k) => Math.round(BAR_MIN + (BAR_MAX - BAR_MIN) * v * k));
}

/** `m:ss` (then `h:mm:ss`) since `since`. */
export function elapsed(since: number, now: number): string {
  const s = Math.max(0, Math.floor((now - since) / 1000));
  const two = (n: number) => String(n).padStart(2, '0');
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h > 0 ? `${h}:${two(m)}:${two(s % 60)}` : `${m}:${two(s % 60)}`;
}

/** Up to two capital initials of a name (letters only), for the caller's avatar; '' without letters. */
export function initials(name: string): string {
  return name
    .split(/\s+/)
    .map((w) => [...w].find((c) => /\p{L}/u.test(c)) ?? '')
    .filter(Boolean)
    .slice(0, 2)
    .join('')
    .toLocaleUpperCase('fr-FR');
}
