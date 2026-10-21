import { useEffect, useRef, useState } from 'react';
import { accentPref, useA11y } from '../theme/theme';
import {
  ACCENT_ORB,
  BLINK_MS,
  HAPPY_MS,
  LOOKS,
  REST_FPS,
  SHAKE_MS,
  benchEnabled,
  fpsCap,
  initialUniforms,
  isAnimated,
  isSettled,
  lighten,
  lookAt,
  lookToward,
  nextBlinkMs,
  parseCssRgb,
  snapTo,
  stepToward,
  voiceTarget,
  type EyeStyle,
  type OrbTier,
  type RestPref,
  type Rgb,
  type Vec2,
} from './look';
import { OrbFallback } from './OrbFallback';
import type { OrbState } from './orbState';
import { OrbRenderer } from './renderer';

/** Live inputs written by the orb window (core events) and read by the render loop. */
export interface OrbInput {
  /** Look direction toward the global cursor (`lookToward`), `null` when unknown. */
  cursor: Vec2 | null;
  /** Direction of the confirmation card (core event `orb-gaze`), `null` when hidden. */
  gaze: Vec2 | null;
  /** Voice level 0..1 and when it arrived (`performance.now()`). */
  level: number;
  levelAt: number;
  /** Last click on the orb (happy eyes). */
  happyAt: number;
  /** Set by the orb: asks for frames after an input changed. */
  wake: () => void;
}

export const createOrbInput = (): OrbInput => ({
  cursor: null,
  gaze: null,
  level: 0,
  levelAt: -Infinity,
  happyAt: -Infinity,
  wake: () => undefined,
});

/** A level older than this is stale: the voice went quiet or stopped sending. */
const LEVEL_FRESH_MS = 400;
const VOICE_TAU_MS = 70;

/** Sphere inks for the current accent; the macOS accent is read from the computed style. */
function readAccent(): readonly [Rgb, Rgb] {
  const pref = accentPref(document.documentElement.dataset.accent);
  if (pref !== 'system') return ACCENT_ORB[pref];
  const probe = document.createElement('span');
  probe.style.color = 'var(--accent)';
  document.body.appendChild(probe);
  const c = parseCssRgb(getComputedStyle(probe).color);
  probe.remove();
  return c ? [c, lighten(c)] : ACCENT_ORB.system;
}

/** A WebGL2 context with the orb's attributes, or `null` (then the static fallback shows). */
function context(canvas: HTMLCanvasElement): WebGL2RenderingContext | null {
  try {
    return canvas.getContext('webgl2', {
      alpha: true,
      premultipliedAlpha: true,
      antialias: false,
      depth: false,
      stencil: false,
      powerPreference: 'low-power',
    });
  } catch {
    return null;
  }
}

interface OrbProps {
  state: OrbState;
  label: string;
  hint?: string;
  /** Left button pressed (the orb window drags itself); without it a click shows happy eyes. */
  onDragStart?: () => void;
  onContextMenu?: () => void;
  input?: OrbInput;
  eyes?: EyeStyle;
  rest?: RestPref;
  tier?: OrbTier;
}

/**
 * The orb: a volumetric glass sphere with eyes (three.js, one shader plus a small bloom).
 * Renders only when something changes or animates, capped per tier; static fallback without
 * WebGL2 or after a lost context.
 */
export function Orb({ state, label, hint, onDragStart, onContextMenu, input, eyes = 'almond', rest = 'breathe', tier = 'low' }: OrbProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const benchRef = useRef<HTMLPreElement>(null);
  const [failed, setFailed] = useState(false);
  const { reduceMotion } = useA11y();
  const own = useRef<OrbInput | null>(null);
  own.current ??= createOrbInput();
  const inp = input ?? own.current;
  // Read by the loop without restarting it.
  const live = useRef({ state, eyes, rest, reduced: reduceMotion });
  live.current = { state, eyes, rest, reduced: reduceMotion };
  // The high tier steps down for good if this machine cannot hold its frame rate.
  const [stepDown, setStepDown] = useState(false);
  const activeTier: OrbTier = stepDown ? 'low' : tier;

  useEffect(() => inp.wake(), [state, eyes, rest, reduceMotion, inp]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const gl = context(canvas);
    if (!gl) {
      setFailed(true);
      return;
    }
    let renderer: OrbRenderer;
    try {
      renderer = new OrbRenderer(canvas, gl, activeTier);
    } catch {
      setFailed(true);
      return;
    }
    const accent = readAccent();
    const bench = benchEnabled(window.location.search, import.meta.env.DEV) ? { times: [] as number[], frames: 0, since: performance.now() } : null;

    let u = initialUniforms();
    let voice = 0;
    let time = 0;
    let spin = 0;
    let markAngle = 0;
    let beadAngle = 0;
    let last = -1;
    let raf = 0;
    let blinkAt = -Infinity;
    let blinkTimer = 0;
    let errorSince = -Infinity;
    let prevState: OrbState | null = null;
    // Slow frames counted across bursts (rendering is on demand: no long continuous window).
    let slow = 0;
    let chained = false;

    const resize = () => {
      const r = canvas.getBoundingClientRect();
      renderer.resize(r.width, r.height, window.devicePixelRatio || 1);
      inp.wake();
    };
    const observer = new ResizeObserver(resize);
    observer.observe(canvas);

    const tick = (now: number) => {
      raf = 0;
      const { state: s, reduced, rest: restPref, eyes: eyeStyle } = live.current;
      const animated = isAnimated(s, reduced);
      const breathing = !reduced && restPref === 'breathe' && s !== 'offline';
      const cap = animated ? fpsCap(activeTier) : breathing && s === 'sleeping' ? REST_FPS : fpsCap(activeTier);
      if (last >= 0 && now - last < 1000 / cap - 2) {
        raf = requestAnimationFrame(tick);
        return;
      }
      // After an idle pause the first frame starts from zero: transitions never jump.
      const dt = last < 0 ? 0 : Math.min(100, now - last);
      if (chained && activeTier === 'high' && now - last > (1000 / cap) * 1.6 && ++slow >= 90) setStepDown(true);
      last = now;
      if (s !== prevState) {
        if (s === 'error' && !reduced) errorSince = now;
        prevState = s;
      }

      const target = LOOKS[s];
      const cursor: Vec2 = reduced ? [0, 0] : (inp.cursor ?? [0, 0]);
      const look = lookAt(s, cursor, inp.gaze);
      const running = animated || breathing;
      if (running) {
        const sec = dt / 1000;
        time += sec;
        spin += sec * (0.1 + u.energy * 0.3);
        markAngle += sec * u.markSpeed;
        beadAngle += sec * 0.8;
      }
      u = reduced ? snapTo(target, look) : stepToward(u, target, look, dt);
      const fresh = now - inp.levelAt < LEVEL_FRESH_MS;
      const vt = reduced ? 0 : voiceTarget(s, inp.level, fresh, time);
      voice += (vt - voice) * (1 - Math.exp(-dt / VOICE_TAU_MS));

      const blinkT = (now - blinkAt) / BLINK_MS;
      const blink = blinkT >= 0 && blinkT < 1 ? Math.sin(blinkT * Math.PI) : 0;
      const happyT = now - inp.happyAt;
      const happyOn = happyT >= 0 && happyT < HAPPY_MS;
      const happy = happyOn ? Math.min(1, happyT / 120, (HAPPY_MS - happyT) / 220) : 0;
      const bounce = happyOn && !reduced ? Math.sin(happyT * 0.012) * 0.016 * (1 - happyT / HAPPY_MS) : 0;
      const shakeT = (now - errorSince) / SHAKE_MS;
      const shake = shakeT >= 0 && shakeT < 1 ? Math.sin(shakeT * Math.PI * 6) * 0.045 * (1 - shakeT) : 0;
      const scale = breathing ? 1 + 0.016 * Math.sin(time * 1.6) : 1;

      const start = bench ? performance.now() : 0;
      renderer.render({
        u,
        time,
        spin,
        markAngle,
        beadAngle,
        voice,
        scale,
        open: u.open * (1 - blink),
        happy,
        bounce,
        shake,
        accent,
        eyes: eyeStyle,
      });
      if (bench && benchRef.current) {
        bench.times.push(performance.now() - start);
        bench.frames++;
        if (bench.times.length >= 60) {
          const sorted = [...bench.times].sort((a, b) => a - b);
          const minutes = (performance.now() - bench.since) / 60000;
          benchRef.current.textContent = `${s} · p50 ${sorted[30]!.toFixed(2)} ms · p90 ${sorted[54]!.toFixed(2)} ms · ${Math.round(bench.frames / minutes)}/min`;
          bench.times = [];
        }
      }

      const more =
        running || !isSettled(u, target, look) || blink > 0 || blinkT < 0 || happyOn || shakeT < 1 || Math.abs(voice - vt) > 0.004;
      chained = more && !document.hidden;
      if (chained) raf = requestAnimationFrame(tick);
      else last = -1;
    };

    const wake = () => {
      if (!raf && !document.hidden) raf = requestAnimationFrame(tick);
    };
    inp.wake = wake;

    // Blinks every 3.5–9 s, never hidden, offline or with reduced motion.
    const scheduleBlink = () => {
      blinkTimer = window.setTimeout(() => {
        const { state: s, reduced } = live.current;
        if (!document.hidden && !reduced && s !== 'offline' && s !== 'error') {
          blinkAt = performance.now();
          wake();
        }
        scheduleBlink();
      }, nextBlinkMs(Math.random));
    };
    scheduleBlink();

    const onPointer = (e: PointerEvent) => {
      // Inside the orb's own window the core's cursor events stop: the page's pointer stands in.
      const r = canvas.getBoundingClientRect();
      inp.cursor = lookToward(e.clientX - (r.left + r.width / 2), e.clientY - (r.top + r.height / 2));
      wake();
    };
    const onVisibility = () => {
      if (!document.hidden) wake();
    };
    const onLost = (e: Event) => {
      e.preventDefault();
      setFailed(true);
    };
    window.addEventListener('pointermove', onPointer);
    document.addEventListener('visibilitychange', onVisibility);
    canvas.addEventListener('webglcontextlost', onLost);
    resize();

    return () => {
      cancelAnimationFrame(raf);
      window.clearTimeout(blinkTimer);
      observer.disconnect();
      window.removeEventListener('pointermove', onPointer);
      document.removeEventListener('visibilitychange', onVisibility);
      canvas.removeEventListener('webglcontextlost', onLost);
      inp.wake = () => undefined;
      renderer.dispose();
    };
  }, [activeTier, inp]);

  return (
    <div
      className="orb"
      role="img"
      aria-label={label}
      title={hint ? `${label}\n${hint}` : label}
      data-orb-state={state}
      onMouseDown={(e) => {
        if (e.button !== 0) return;
        if (onDragStart) onDragStart();
        else {
          inp.happyAt = performance.now();
          inp.wake();
        }
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        onContextMenu?.();
      }}
    >
      {failed ? <OrbFallback state={state} eyes={eyes} /> : <canvas ref={canvasRef} className="orb-canvas" />}
      {import.meta.env.DEV && benchEnabled(window.location.search, true) ? <pre ref={benchRef} className="orb-bench" /> : null}
    </div>
  );
}
