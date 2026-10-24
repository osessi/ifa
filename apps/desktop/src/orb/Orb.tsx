import { useEffect, useRef, useState } from 'react';
import { accentPref, useA11y } from '../theme/theme';
import {
  ACCENT_ORB,
  BLINK_MS,
  HAPPY_MS,
  LOOKS,
  SHAKE_MS,
  STEP_DOWN_WINDOW,
  benchEnabled,
  GLIDE_FPS,
  frameCap,
  initialUniforms,
  isSettled,
  lighten,
  lookAt,
  lookToward,
  nextBlinkMs,
  parseCssRgb,
  shouldStepDown,
  snapTo,
  stepToward,
  voiceTarget,
  withMood,
  type EyeStyle,
  type OrbTier,
  type RestPref,
  type Rgb,
  type Vec2,
} from './look';
import { Icon } from '../ui/Icon';
import { dropLook, type DropPhase } from './dropLook';
import { OrbFallback } from './OrbFallback';
import type { OrbState, VitalsMood } from './orbState';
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
  /** A file given to the orb (`dropLook`) and when that phase began (`performance.now()`). */
  drop?: DropPhase;
  dropAt?: number;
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
    const gl = canvas.getContext('webgl2', {
      alpha: true,
      premultipliedAlpha: true,
      antialias: false,
      depth: false,
      stencil: false,
      powerPreference: 'low-power',
    });
    // The HDR passes render to half-float targets: without this extension they would stay blank.
    return gl?.getExtension('EXT_color_buffer_float') ? gl : null;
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
  /** Ringing reminders, a small count at the orb's edge (always visible when > 0). */
  badge?: number;
  /** Do-not-disturb is on: a small moon at the orb's edge. */
  dnd?: boolean;
  /** The machine's mood (`orb-vitals`), shown at rest only. */
  mood?: VitalsMood;
  /** A preview (settings tiles, gallery): hidden from assistive tech, no tooltip, no grab cursor. */
  decorative?: boolean;
  /** A preview: no frame while scrolled out of view or while its window is in the background. */
  pauseUnseen?: boolean;
  /** A file is dragged (`open`) or over the orb (`hover`): with reduced motion or no WebGL, a still ring says so. */
  dropZone?: 'open' | 'hover' | null;
}

/**
 * The orb: a volumetric glass sphere with eyes (three.js, one shader plus a small bloom).
 * Renders only when something changes or animates, capped per tier; static fallback without
 * WebGL2 or after a lost context.
 */
export function Orb({
  state,
  label,
  hint,
  onDragStart,
  onContextMenu,
  input,
  eyes = 'soft',
  rest = 'breathe',
  tier = 'low',
  badge = 0,
  dnd = false,
  mood = 'calm',
  decorative = false,
  pauseUnseen = false,
  dropZone = null,
}: OrbProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const benchRef = useRef<HTMLPreElement>(null);
  const [failed, setFailed] = useState(false);
  const { reduceMotion } = useA11y();
  const own = useRef<OrbInput | null>(null);
  own.current ??= createOrbInput();
  const inp = input ?? own.current;
  // Read by the loop without restarting it.
  const live = useRef({ state, eyes, rest, reduced: reduceMotion, mood });
  live.current = { state, eyes, rest, reduced: reduceMotion, mood };
  // The high tier steps down for good if this machine cannot hold its frame rate.
  const [stepDown, setStepDown] = useState(false);
  const activeTier: OrbTier = stepDown ? 'low' : tier;

  useEffect(() => inp.wake(), [state, eyes, rest, reduceMotion, mood, inp]);

  // The accent follows the settings live: the root's `data-accent` (or the macOS accent it carries in
  // its style) changes, the sphere's inks follow.
  const accent = useRef<readonly [Rgb, Rgb]>(ACCENT_ORB.indigo);
  const [, setAccentRev] = useState(0);
  useEffect(() => {
    const watch = new MutationObserver(() => {
      accent.current = readAccent();
      setAccentRev((n) => n + 1);
      inp.wake();
    });
    watch.observe(document.documentElement, { attributes: true, attributeFilter: ['data-accent', 'data-theme', 'style'] });
    return () => watch.disconnect();
  }, [inp]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    if (failed) return;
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
    accent.current = readAccent();
    const bench = benchEnabled(window.location.search, import.meta.env.DEV) ? { times: [] as number[], frames: 0, since: performance.now() } : null;

    let u = initialUniforms();
    let voice = 0;
    let time = 0;
    let spin = 0;
    let markAngle = 0;
    let beadAngle = 0;
    let sparkAngle = 0;
    let last = -1;
    let raf = 0;
    // Waits for the next allowed frame (never polls rAF at the display rate).
    let pace = 0;
    let blinkAt = -Infinity;
    let blinkTimer = 0;
    let errorSince = -Infinity;
    let prevState: OrbState | null = null;
    // Late flags of the recent chained frames (sliding window, reset when the chain breaks).
    let late: boolean[] = [];
    let chained = false;
    // Set by `pauseUnseen` previews: scrolled out of view, or their window in the background.
    let offscreen = false;
    let background = false;
    const hidden = () => document.hidden || offscreen || background;

    const resize = () => {
      const r = canvas.getBoundingClientRect();
      renderer.resize(r.width, r.height, window.devicePixelRatio || 1);
      inp.wake();
    };
    const observer = new ResizeObserver(resize);
    observer.observe(canvas);
    // Moving to a screen of another scale changes the device pixel ratio, not the CSS size.
    let dprQuery: MediaQueryList | null = null;
    const watchDpr = () => {
      dprQuery?.removeEventListener('change', onDpr);
      dprQuery = typeof matchMedia === 'function' ? matchMedia(`(resolution: ${window.devicePixelRatio || 1}dppx)`) : null;
      dprQuery?.addEventListener('change', onDpr);
    };
    function onDpr() {
      resize();
      watchDpr();
    }
    watchDpr();

    const tick = (now: number) => {
      raf = 0;
      const { state: s, reduced, rest: restPref, eyes: eyeStyle, mood: m } = live.current;
      const continuous = frameCap(s, reduced, restPref, activeTier);
      const breathing = s === 'sleeping' && continuous > 0;
      // Glides, blinks, happy eyes and the shake still render in a still state, at most at the cursor's own rate.
      const cap = continuous || GLIDE_FPS;
      const wait = last < 0 ? 0 : 1000 / cap - (now - last) - 2;
      if (wait > 0) {
        pace = window.setTimeout(() => {
          pace = 0;
          raf = requestAnimationFrame(tick);
        }, wait);
        return;
      }
      // After an idle pause the first frame starts from zero: transitions never jump.
      const dt = last < 0 ? 0 : Math.min(100, now - last);
      if (chained && activeTier === 'high' && continuous > 0) {
        late.push(now - last > (1000 / cap) * 1.6);
        if (late.length > STEP_DOWN_WINDOW) late.shift();
        if (shouldStepDown(late)) setStepDown(true);
      }
      last = now;
      if (s !== prevState) {
        if (s === 'error' && !reduced) errorSince = now;
        prevState = s;
      }

      const cursor: Vec2 = reduced ? [0, 0] : (inp.cursor ?? [0, 0]);
      // A file being given: the drop choreography overrides the state's look while it lasts (eyes on the file).
      const drop = dropLook(inp.drop ?? 'idle', now - (inp.dropAt ?? 0), reduced, cursor);
      const own = withMood(LOOKS[s], s, m);
      const target = drop.target ? { ...own, ...drop.target, look: drop.target.look ?? null } : own;
      const look = drop.target ? (drop.target.look ?? cursor) : lookAt(s, cursor, inp.gaze);
      const running = continuous > 0;
      if (running) {
        const sec = dt / 1000;
        time += sec;
        spin += sec * (0.1 + u.energy * 0.3);
        markAngle += sec * u.markSpeed;
        beadAngle += sec * 0.8;
        sparkAngle += sec * 3.2;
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
      const scale = (breathing ? 1 + 0.016 * Math.sin(time * 1.6) : 1) * drop.scale;

      const start = bench ? performance.now() : 0;
      renderer.render({
        u,
        time,
        spin,
        markAngle,
        beadAngle,
        sparkAngle,
        voice,
        scale,
        open: u.open * (1 - blink),
        happy: Math.max(happy, drop.happy),
        bounce,
        shake,
        squash: drop.squash,
        shift: drop.shift,
        mouth: drop.mouth,
        accent: accent.current,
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
        running ||
        drop.active ||
        !isSettled(u, target, look) ||
        blink > 0 ||
        blinkT < 0 ||
        happyOn ||
        shakeT < 1 ||
        Math.abs(voice - vt) > 0.004;
      chained = more && !hidden();
      if (chained) raf = requestAnimationFrame(tick);
      else {
        last = -1;
        late = [];
      }
    };

    const wake = () => {
      if (!raf && !pace && !hidden()) raf = requestAnimationFrame(tick);
    };
    inp.wake = wake;

    // Blinks every 3.5–9 s, never hidden, offline or with reduced motion.
    const scheduleBlink = () => {
      blinkTimer = window.setTimeout(() => {
        const { state: s, reduced } = live.current;
        if (!hidden() && !reduced && s !== 'offline' && s !== 'error') {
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
      if (!hidden()) wake();
    };
    // Previews stop when out of view or when their window is in the background (no frame, no blink).
    const io =
      pauseUnseen && typeof IntersectionObserver === 'function'
        ? new IntersectionObserver((entries) => {
            offscreen = entries.some((e) => !e.isIntersecting);
            onVisibility();
          })
        : null;
    io?.observe(canvas);
    const onBlur = () => {
      background = true;
    };
    const onFocus = () => {
      background = false;
      onVisibility();
    };
    if (pauseUnseen) {
      window.addEventListener('blur', onBlur);
      window.addEventListener('focus', onFocus);
    }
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
      window.clearTimeout(pace);
      window.clearTimeout(blinkTimer);
      observer.disconnect();
      dprQuery?.removeEventListener('change', onDpr);
      window.removeEventListener('pointermove', onPointer);
      document.removeEventListener('visibilitychange', onVisibility);
      io?.disconnect();
      window.removeEventListener('blur', onBlur);
      window.removeEventListener('focus', onFocus);
      canvas.removeEventListener('webglcontextlost', onLost);
      inp.wake = () => undefined;
      renderer.dispose();
    };
    // A lost context (or failure) tears all of this down: the static fallback takes over.
  }, [activeTier, inp, failed, pauseUnseen]);

  return (
    <div className="orb-wrap">
      <div
        className="orb"
        {...(decorative ? { 'aria-hidden': true, 'data-decorative': '' } : { role: 'img', 'aria-label': label, title: hint ? `${label}\n${hint}` : label })}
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
      {dropZone && (reduceMotion || failed) && <span className="orb-drop-ring" data-zone={dropZone} aria-hidden="true" />}
      {dnd && (
        <span className="orb-moon" aria-hidden="true">
          <Icon name="moon" size={11} />
        </span>
      )}
      {badge > 0 && (
        <span className="orb-badge" aria-hidden="true">
          {badge > 9 ? '9+' : badge}
        </span>
      )}
    </div>
  );
}
