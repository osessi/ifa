/** Durations (ms) and easings mirrored from `tokens.css` for code-driven animation (the orb). */
export const MOTION = { instant: 100, fast: 160, base: 240, slow: 400, orb: 600 } as const;

export const EASING = {
  standard: 'cubic-bezier(.2, 0, 0, 1)',
  emphasized: 'cubic-bezier(.3, 0, 0, 1.15)',
} as const;

/** Duration of `name`, 0 when the owner asked for reduced motion. */
export function duration(name: keyof typeof MOTION, reduced: boolean): number {
  return reduced ? 0 : MOTION[name];
}
