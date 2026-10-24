import { describe, expect, it } from 'vitest';
import { MOTION } from '../theme/motion';
import {
  ACCENT_ORB,
  LOOKS,
  REST_FPS,
  benchEnabled,
  eyesPref,
  fpsCap,
  frameCap,
  isClick,
  shouldStepDown,
  withMood,
  STEP_DOWN_WINDOW,
  initialUniforms,
  isAnimated,
  isSettled,
  lookAt,
  lookToward,
  nextBlinkMs,
  orbTier,
  parseCssRgb,
  restPref,
  stepToward,
  toLinear,
  voiceTarget,
} from './look';
import type { OrbState } from './orbState';

const STATES: OrbState[] = [
  'sleeping',
  'listening',
  'thinking',
  'consulting',
  'acting',
  'confirming',
  'speaking',
  'error',
  'offline',
];

/** Deterministic rng (mulberry32). */
function seeded(seed: number): () => number {
  let a = seed;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

describe('look', () => {
  it('every_state_has_a_look', () => {
    for (const s of STATES) {
      const look = LOOKS[s];
      expect(look, s).toBeDefined();
      for (const c of look.tone) expect(c).toBeGreaterThanOrEqual(0);
      expect(look.open).toBeGreaterThanOrEqual(0);
      expect(look.open).toBeLessThanOrEqual(1);
    }
  });

  it('iris colour per state: rest neutral, listen blue, speak violet, think amber, act red', () => {
    const hue = (s: OrbState) => {
      const [r, g, b] = LOOKS[s].tone;
      return { r, g, b };
    };
    expect(LOOKS.sleeping.iris).toBe(0);
    expect(LOOKS.sleeping.toneAmt).toBe(0);
    const listen = hue('listening');
    expect(listen.b).toBeGreaterThan(listen.r);
    const speak = hue('speaking');
    expect(speak.b).toBeGreaterThan(speak.g);
    expect(speak.r).toBeGreaterThan(speak.g);
    const think = hue('thinking');
    expect(think.r).toBeGreaterThan(think.b);
    expect(think.g).toBeGreaterThan(think.b);
    const act = hue('acting');
    expect(act.r).toBeGreaterThan(act.g * 4);
    for (const s of ['listening', 'speaking', 'thinking', 'acting'] as const) expect(LOOKS[s].iris).toBe(1);
    // Du marks turn only while Ifa thinks, consults or acts.
    for (const s of STATES) expect(LOOKS[s].marks > 0).toBe(s === 'thinking' || s === 'consulting' || s === 'acting');
    expect(LOOKS.consulting.beads).toBe(1);
    for (const s of STATES) if (s !== 'consulting') expect(LOOKS[s].beads).toBe(0);
    // Acting has its own cue: arcs of its colour round the sphere, nowhere else.
    for (const s of STATES) expect(LOOKS[s].sparks).toBe(s === 'acting' ? 1 : 0);
  });

  it('calm contour at rest, living contour in the active states', () => {
    expect(LOOKS.sleeping.wob).toBe(0);
    for (const s of ['listening', 'speaking', 'thinking', 'consulting', 'acting'] as const) expect(LOOKS[s].wob).toBe(1);
  });

  it('reduced_motion_never_animates', () => {
    for (const s of STATES) expect(isAnimated(s, true)).toBe(false);
  });

  it('idle_states_not_animated', () => {
    for (const s of ['sleeping', 'error', 'offline'] as const) expect(isAnimated(s, false)).toBe(false);
    for (const s of ['listening', 'thinking', 'consulting', 'acting', 'confirming', 'speaking'] as const)
      expect(isAnimated(s, false)).toBe(true);
  });

  it('step_toward_converges_within_orb_duration', () => {
    let u = initialUniforms();
    const target = LOOKS.acting;
    const frame = 1000 / 60;
    for (let t = 0; t < MOTION.orb; t += frame) u = stepToward(u, target, [0, 0], frame);
    expect(isSettled(u, target, [0, 0])).toBe(true);
    expect(Math.abs(u.energy - target.energy)).toBeLessThan(0.01);
    // Half way it is still moving.
    let v = initialUniforms();
    v = stepToward(v, target, [0, 0], MOTION.orb / 6);
    expect(isSettled(v, target, [0, 0])).toBe(false);
  });

  it('step_toward is frame-rate independent', () => {
    let a = initialUniforms();
    let b = initialUniforms();
    for (let i = 0; i < 6; i++) a = stepToward(a, LOOKS.listening, [0.5, 0.2], 50);
    for (let i = 0; i < 2; i++) b = stepToward(b, LOOKS.listening, [0.5, 0.2], 150);
    expect(a.energy).toBeCloseTo(b.energy, 5);
    expect(a.look[0]).toBeCloseTo(b.look[0], 5);
  });

  it('blink_delay_bounds', () => {
    const rng = seeded(42);
    let min = Infinity;
    let max = -Infinity;
    for (let i = 0; i < 1000; i++) {
      const d = nextBlinkMs(rng);
      min = Math.min(min, d);
      max = Math.max(max, d);
    }
    expect(min).toBeGreaterThanOrEqual(3500);
    expect(max).toBeLessThanOrEqual(9000);
    expect(max - min).toBeGreaterThan(4000);
  });

  it('fps_cap_by_tier', () => {
    expect(fpsCap('high')).toBe(60);
    expect(fpsCap('low')).toBe(30);
    expect(REST_FPS).toBeLessThanOrEqual(20);
  });

  it('error_renders_nothing_after_its_shake', () => {
    expect(frameCap('error', false, 'breathe', 'high')).toBe(0);
    expect(frameCap('offline', false, 'breathe', 'high')).toBe(0);
  });

  it('breathing_is_capped_at_rest_fps', () => {
    expect(frameCap('sleeping', false, 'breathe', 'high')).toBe(REST_FPS);
    expect(frameCap('sleeping', false, 'breathe', 'low')).toBe(REST_FPS);
  });

  it('still_rest_renders_nothing', () => {
    expect(frameCap('sleeping', false, 'still', 'high')).toBe(0);
    for (const s of STATES) expect(frameCap(s, true, 'breathe', 'high')).toBe(0);
  });

  it('active states run at the tier cap', () => {
    expect(frameCap('listening', false, 'still', 'high')).toBe(60);
    expect(frameCap('thinking', false, 'breathe', 'low')).toBe(30);
  });

  it('steps down only when half of a full window of frames is late', () => {
    const window = (late: number) => Array.from({ length: STEP_DOWN_WINDOW }, (_, i) => i < late);
    expect(shouldStepDown(window(STEP_DOWN_WINDOW / 2))).toBe(true);
    expect(shouldStepDown(window(STEP_DOWN_WINDOW / 2 - 1))).toBe(false);
    // Scattered hiccups over a long session never add up: only a full recent window counts.
    expect(shouldStepDown(Array(60).fill(true))).toBe(false);
  });

  it('happy eyes only for a quick click, never a press-and-hold or a drag', () => {
    expect(isClick(0, 200, false)).toBe(true);
    expect(isClick(0, 800, false)).toBe(false);
    expect(isClick(0, 100, true)).toBe(false);
  });

  it('tier: Apple silicon high, anything else low', () => {
    expect(orbTier(true)).toBe('high');
    expect(orbTier(false)).toBe('low');
  });

  it('bench_ignored_in_production', () => {
    expect(benchEnabled('?view=orb&bench=1', false)).toBe(false);
    expect(benchEnabled('?view=orb&bench=1', true)).toBe(true);
    expect(benchEnabled('?view=orb', true)).toBe(false);
  });
});

describe('gaze', () => {
  it('looks toward the pointer, y up, unit-clamped', () => {
    const [x, y] = lookToward(640, 0);
    expect(x).toBeCloseTo(1);
    expect(y).toBeCloseTo(0);
    const [, up] = lookToward(0, -1000);
    expect(up).toBeCloseTo(1);
    const [nx, ny] = lookToward(-80, 80);
    expect(nx).toBeLessThan(0);
    expect(ny).toBeLessThan(0);
    expect(Math.hypot(nx, ny)).toBeLessThan(1);
    expect(lookToward(0, 0)).toEqual([0, 0]);
  });

  it('states override the cursor; confirming looks toward the card', () => {
    const cursor: [number, number] = [0.9, 0];
    expect(lookAt('sleeping', cursor, null)).toEqual(cursor);
    expect(lookAt('listening', cursor, null)).toEqual(cursor);
    expect(lookAt('thinking', cursor, null)[1]).toBeGreaterThan(0.5);
    expect(lookAt('acting', cursor, null)).toEqual(LOOKS.acting.look);
  });

  it('confirming_looks_toward_gaze', () => {
    expect(lookAt('confirming', [0.9, 0.9], [-0.8, -0.6])).toEqual([-0.8, -0.6]);
    // No card position known: the eyes look down, toward where the card usually is.
    const [x, y] = lookAt('confirming', [0.9, 0.9], null);
    expect(x).toBe(0);
    expect(y).toBeLessThan(0);
  });
});

describe('voice level', () => {
  it('uses the real level while listening or speaking', () => {
    expect(voiceTarget('listening', 0.7, true, 1)).toBe(0.7);
    expect(voiceTarget('speaking', 0.2, true, 1)).toBe(0.2);
  });

  it('a gentle made-up level otherwise, none at rest', () => {
    expect(voiceTarget('sleeping', 0.9, true, 1)).toBe(0);
    const v = voiceTarget('speaking', 0, false, 1.3);
    expect(v).toBeGreaterThan(0);
    expect(v).toBeLessThanOrEqual(1);
    for (let t = 0; t < 10; t += 0.1) {
      const w = voiceTarget('thinking', 0, false, t);
      expect(w).toBeGreaterThanOrEqual(0);
      expect(w).toBeLessThan(0.5);
    }
  });
});

describe('settings and colours', () => {
  it('eye and rest preferences fall back to their defaults', () => {
    expect(eyesPref('soft')).toBe('soft');
    expect(eyesPref('pills')).toBe('pills');
    // Never chosen (or unreadable): soft almonds; a saved choice, even « almond », is kept.
    expect(eyesPref('round')).toBe('soft');
    expect(eyesPref(null)).toBe('soft');
    expect(eyesPref('almond')).toBe('almond');
    expect(restPref('still')).toBe('still');
    expect(restPref(undefined)).toBe('breathe');
  });

  it('every accent has two linear colours', () => {
    for (const [, [a, b]] of Object.entries(ACCENT_ORB)) {
      for (const c of [...a, ...b]) {
        expect(c).toBeGreaterThanOrEqual(0);
        expect(c).toBeLessThanOrEqual(1);
      }
    }
  });

  it('parses a computed CSS colour into linear RGB', () => {
    const c = parseCssRgb('rgb(255, 0, 128)');
    expect(c).not.toBeNull();
    expect(c![0]).toBeCloseTo(1);
    expect(c![1]).toBe(0);
    expect(c![2]).toBeCloseTo(toLinear(128 / 255));
    expect(parseCssRgb('color(display-p3 1 0 0)')).not.toBeNull();
    expect(parseCssRgb('nonsense')).toBeNull();
  });
});

describe('machine moods', () => {
  it('moods_show_only_at_rest', () => {
    const rest = LOOKS.sleeping;
    expect(withMood(rest, 'sleeping', 'calm')).toBe(rest);
    const busy = withMood(rest, 'sleeping', 'busy');
    expect(busy.energy).toBeGreaterThan(rest.energy);
    expect(busy.squint).toBeGreaterThan(rest.squint);
    expect(withMood(rest, 'sleeping', 'hot').toneAmt).toBeGreaterThan(0);
    expect(withMood(rest, 'sleeping', 'sleepy').open).toBeLessThan(1);
    // An active state keeps its own look.
    expect(withMood(LOOKS.listening, 'listening', 'hot')).toBe(LOOKS.listening);
  });

  it('a_mood_adds_no_frames', () => {
    // The frame rate is the state's: a busy or hot machine never animates a still orb.
    expect(frameCap('sleeping', false, 'still', 'low')).toBe(0);
    expect(frameCap('sleeping', true, 'breathe', 'low')).toBe(0);
  });
});
