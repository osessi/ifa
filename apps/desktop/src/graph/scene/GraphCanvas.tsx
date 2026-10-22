import '../graph.css';
import { Canvas, useFrame, useThree } from '@react-three/fiber';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import * as THREE from 'three';
import { toDay } from '../filters';
import { LABEL_BUDGET, labelText, pickLabels, projectSlots } from '../labels';
import { bloomOffsets, flightStart } from '../layout';
import type { Focus, NavAction, NavContext, NavState } from '../nav';
import { FrameWindow, adapt, chooseTier, initialQuality, type Quality, type Tier } from '../quality';
import { ageOf, arcOf, dayKeyOf, msUntilNextMidnight, spiralPoint } from '../spiral';
import { EMPTY_TYPE, EMPTY_EDGE, type GraphStore, type StoreNode } from '../store';
import { THEME, isSummaryType } from '../theme';
import { Arm } from './Arm';
import { CameraRig } from './CameraRig';
import { Edges } from './Edges';
import { Effects } from './Effects';
import { Nodes } from './Nodes';
import { sceneUniforms, shownCpu, type SceneUniforms } from './shaders';

type V3 = [number, number, number];

/** What the scene's parts share, mutated in place (never React state: it changes every frame). */
export interface SceneShared {
  store: GraphStore;
  uniforms: SceneUniforms;
  /** Animated positions, xyz per slot (the node instances read this array). */
  cur: Float32Array;
  /** Where the positions are heading (layout, plus the bloom of a focused entity). */
  target: Float32Array;
  motion: { from: Float32Array; t0: number; active: boolean };
  /** The node id each slot held at the last flight (a recycled slot does not fly in from its old occupant). */
  slotIds: (string | undefined)[];
  /** Per slot: 0 rest, 1 related to the focus, 2 the focus. */
  hi: Float32Array;
  /** Per slot: importance, 2 for summaries and months (never cut by quality). */
  imp: Float32Array;
  /** Screen x, y (px) and depth per slot, from the last rendered frame. */
  projected: Float32Array;
  camPos: THREE.Vector3;
  hovered: number | null;
  dirty: { nodesMeta: boolean; nodesPos: boolean; edgesMeta: boolean; edgesPos: boolean };
  visible(slot: number): boolean;
  onLabels: ((picked: number[]) => void) | null;
}

function createShared(store: GraphStore): SceneShared {
  const n = store.capacity;
  const shared: SceneShared = {
    store,
    uniforms: sceneUniforms(),
    cur: new Float32Array(3 * n),
    target: new Float32Array(3 * n),
    motion: { from: new Float32Array(3 * n), t0: 0, active: false },
    slotIds: new Array<string | undefined>(n),
    hi: new Float32Array(n),
    imp: new Float32Array(n),
    projected: new Float32Array(3 * n),
    camPos: new THREE.Vector3(),
    hovered: null,
    dirty: { nodesMeta: true, nodesPos: true, edgesMeta: true, edgesPos: true },
    visible(s) {
      const b = store.buffers;
      const c = shared.cur;
      return shownCpu(
        {
          typeIndex: b.typeIndex[s]!,
          firstDay: b.firstDay[s]!,
          lastDay: b.lastDay[s]!,
          lod: b.lod[s]!,
          imp: shared.imp[s]!,
          hi: shared.hi[s]!,
          camDistance: Math.hypot(c[3 * s]! - shared.camPos.x, c[3 * s + 1]! - shared.camPos.y, c[3 * s + 2]! - shared.camPos.z),
        },
        shared.uniforms,
      );
    },
    onLabels: null,
  };
  return shared;
}

export interface GraphCanvasProps {
  store: GraphStore;
  /** Bumped whenever the store or the positions change. */
  version: number;
  /** Layout positions, xyz per slot (`placeAll` then the entity force). */
  positions: Float32Array;
  nav: NavState;
  ctx: NavContext;
  /** Type mask and time range (float days, `toDay`). */
  filter: { mask: number; from: number; to: number };
  timeZone: string;
  dispatch: (a: NavAction) => void;
  /** Local midnight passed: the new day key (the caller re-runs the layout and `rebase`s). */
  onMidnight: (today: string) => void;
  onQuality?: (q: Quality, tier: Tier) => void;
  /** Dev bench only: forces the tier (its quality becomes the ceiling). */
  forceTier?: Tier | null;
  /** Dev bench only: called with `performance.now()` on every rendered frame. */
  onFrame?: (now: number) => void;
  /** The core's CPU architecture (`graph_cpu_arch`): picks the tier when WebKit masks the GPU name. */
  cpuArch?: string | null;
}

const REDUCED = '(prefers-reduced-motion: reduce)';

/** The system's « Réduire les animations », followed live. */
function useReducedMotion(): boolean {
  const [reduced, setReduced] = useState(() => globalThis.matchMedia?.(REDUCED).matches ?? false);
  useEffect(() => {
    const mq = globalThis.matchMedia?.(REDUCED);
    if (!mq) return;
    const on = () => setReduced(mq.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, []);
  return reduced;
}
const top = (nav: NavState): Focus => nav.stack[nav.stack.length - 1]!;
const DATE = /^\d{4}-\d{2}-\d{2}$/;
const ease = (x: number) => 1 - (1 - x) ** 3;

/** Where a focus id sits: its slot's target position, or (a day key without summary) its place on the arm. */
function positionOf(shared: SceneShared, ctx: NavContext, id: string): V3 | null {
  const s = shared.store.slotOf(id);
  if (s !== undefined) return [shared.target[3 * s]!, shared.target[3 * s + 1]!, shared.target[3 * s + 2]!];
  if (!DATE.test(id)) return null;
  const p = new Float32Array(3);
  spiralPoint(arcOf(Math.max(0, ageOf(id, ctx.today))), p, 0);
  return [p[0]!, p[1]!, p[2]!];
}

/** Radius of the loaded spiral (its oldest day with content). */
function spiralRadius(ctx: NavContext): number {
  const oldest = ctx.days[ctx.days.length - 1];
  if (!oldest) return 0;
  const p = new Float32Array(3);
  spiralPoint(arcOf(Math.max(0, ageOf(oldest, ctx.today))), p, 0);
  return Math.hypot(p[0]!, p[2]!);
}

/** Aido-Hwedo: the canvas (rendered on demand only) and its DOM label layer. */
export function GraphCanvas(props: GraphCanvasProps) {
  const shared = useMemo(() => createShared(props.store), [props.store]);
  const [quality, setQuality] = useState<Quality>(() => initialQuality('low'));
  const ceiling = useRef<Quality>(initialQuality('low'));
  const tier = useRef<Tier>('low');
  const onQuality = useRef(props.onQuality);
  onQuality.current = props.onQuality;
  const noComposer = quality.bloom === 'off';

  const setQ = (q: Quality) => {
    setQuality(q);
    onQuality.current?.(q, tier.current);
  };

  // The tier, once the GPU is known (and again if the core's CPU architecture arrives later).
  const [gpu, setGpu] = useState<{ renderer: string; maxTextureSize: number } | null>(null);
  useEffect(() => {
    if (!gpu) return;
    tier.current = props.forceTier ?? chooseTier({ ...gpu, cpuArch: props.cpuArch });
    ceiling.current = initialQuality(tier.current);
    setQ(ceiling.current);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- setQ is stable in effect
  }, [gpu, props.cpuArch, props.forceTier]);

  return (
    <div className={`graph-stage${noComposer ? ' graph-vignette' : ''}`}>
      <Canvas
        frameloop="demand"
        dpr={quality.dpr}
        // No default depth/stencil: nothing writes or reads depth (additive glow; focus softening is in the shader).
        gl={{ antialias: false, powerPreference: 'high-performance', alpha: false, depth: false, stencil: false }}
        camera={{ fov: 50, near: 0.1, far: 3000, position: [0, 46, 38] }}
        onCreated={({ gl }) => {
          const ctx = gl.getContext();
          const info = ctx.getExtension('WEBGL_debug_renderer_info');
          const renderer = String(ctx.getParameter(info ? info.UNMASKED_RENDERER_WEBGL : ctx.RENDERER) ?? '');
          setGpu({ renderer, maxTextureSize: Number(ctx.getParameter(ctx.MAX_TEXTURE_SIZE)) });
        }}
      >
        <color attach="background" args={[THEME.background]} />
        <SceneRoot
          {...props}
          shared={shared}
          quality={quality}
          onAdapt={(p90) => {
            const next = adapt(quality, p90, ceiling.current);
            if (next !== quality) setQ(next);
          }}
        />
      </Canvas>
      <LabelLayer shared={shared} today={props.ctx.today} />
    </div>
  );
}

function SceneRoot(p: GraphCanvasProps & { shared: SceneShared; quality: Quality; onAdapt: (p90: number) => void }) {
  const { shared, store, ctx, nav, version, positions, filter, quality } = p;
  const invalidate = useThree((t) => t.invalidate);
  const camera = useThree((t) => t.camera);
  const size = useThree((t) => t.size);
  const reduced = useReducedMotion();
  const focus = top(nav);
  const focusId = focus.level === 'overview' ? null : focus.id;
  const focusSlot = focusId === null ? undefined : store.slotOf(focusId);
  const frames = useMemo(() => new FrameWindow(), []);
  const onAdapt = useRef(p.onAdapt);
  onAdapt.current = p.onAdapt;
  const onFrame = useRef(p.onFrame);
  onFrame.current = p.onFrame;

  // Filters and the day.
  useEffect(() => {
    const u = shared.uniforms;
    u.uTypeMask.value = filter.mask;
    u.uFrom.value = filter.from;
    u.uTo.value = filter.to;
    u.uToday.value = toDay(Date.parse(`${ctx.today}T00:00:00Z`));
    invalidate();
  }, [shared, filter.mask, filter.from, filter.to, ctx.today, invalidate]);

  // The quality cut: below `budgetScale`, only the most important entities and moments stay.
  useEffect(() => {
    const b = store.buffers;
    const items: number[] = [];
    for (let s = 0; s < store.capacity; s++) {
      const t = b.typeIndex[s]!;
      const kept = t === EMPTY_TYPE || isSummaryType(t);
      shared.imp[s] = kept ? 2 : b.importance[s]!;
      if (!kept) items.push(b.importance[s]!);
    }
    items.sort((a, c) => a - c);
    const cut = quality.budgetScale >= 1 || items.length === 0 ? -1 : items[Math.floor((1 - quality.budgetScale) * items.length)]!;
    shared.uniforms.uImpCut.value = cut;
    shared.dirty.nodesMeta = shared.dirty.edgesMeta = true;
    invalidate();
  }, [shared, store, version, quality.budgetScale, invalidate]);

  // Highlight of the focus, its chain, children and neighbours; the rest dims.
  useEffect(() => {
    shared.hi.fill(0);
    const mark = (id: string, v: number) => {
      const s = store.slotOf(id);
      if (s !== undefined) shared.hi[s] = Math.max(shared.hi[s]!, v);
    };
    if (focusId !== null) {
      for (const f of nav.stack) if (f.level !== 'overview') mark(f.id, 1);
      for (const c of ctx.childrenOf(focusId)) {
        mark(c.id, 1);
        if (focus.level === 'period') for (const g of ctx.childrenOf(c.id)) mark(g.id, 1);
      }
      if (focusSlot !== undefined) for (const n of store.neighbours(focusSlot)) shared.hi[n] = Math.max(shared.hi[n]!, 1);
      mark(focusId, 2);
    }
    shared.uniforms.uDim.value = focusId === null ? 1 : THEME.dim;
    shared.dirty.nodesMeta = shared.dirty.edgesMeta = true;
    invalidate();
  }, [shared, store, ctx, nav.stack, focusId, focusSlot, focus.level, version, invalidate]);

  // Target positions: the layout, with a focused entity's neighbour entities blooming around it.
  useEffect(() => {
    const target = positions.slice(0, shared.target.length);
    if (focusSlot !== undefined && store.node(focusSlot).kind === 'entity') {
      const b = store.buffers;
      const weight = new Map<number, number>();
      for (let k = 0; k < b.edgeKind.length; k++) {
        if (b.edgeKind[k] === EMPTY_EDGE) continue;
        const a = b.edgePairs[2 * k]!;
        const z = b.edgePairs[2 * k + 1]!;
        const other = a === focusSlot ? z : z === focusSlot ? a : -1;
        if (other >= 0 && store.node(other).kind === 'entity') weight.set(other, (weight.get(other) ?? 0) + b.edgeWeight[k]!);
      }
      const center: V3 = [target[3 * focusSlot]!, target[3 * focusSlot + 1]!, target[3 * focusSlot + 2]!];
      bloomOffsets(center, [...weight].map(([slot, w]) => ({ slot, weight: w })), target);
    }
    const m = shared.motion;
    flightStart(store, shared.slotIds, shared.cur, target, m.from);
    shared.target.set(target);
    m.t0 = performance.now();
    m.active = !reduced;
    if (reduced) shared.cur.set(target);
    shared.dirty.nodesPos = shared.dirty.edgesPos = true;
    invalidate();
  }, [shared, store, positions, version, focusSlot, reduced, invalidate]);

  // One timer, for the next local midnight; none while the window is hidden.
  const onMidnight = useRef(p.onMidnight);
  onMidnight.current = p.onMidnight;
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const arm = () => {
      if (timer) clearTimeout(timer);
      timer = null;
      if (document.hidden) return;
      const now = Date.now();
      const today = dayKeyOf(now, p.timeZone);
      if (today !== ctx.today) {
        onMidnight.current(today);
        return;
      }
      timer = setTimeout(arm, msUntilNextMidnight(now, p.timeZone) + 1_000);
    };
    arm();
    document.addEventListener('visibilitychange', arm);
    return () => {
      if (timer) clearTimeout(timer);
      document.removeEventListener('visibilitychange', arm);
    };
  }, [p.timeZone, ctx.today]);

  // Labels follow the time cursor and the focus even when the camera stays put.
  useEffect(() => invalidate(), [nav, invalidate]);

  // Motion, then labels, before each rendered frame.
  const viewProj = useMemo(() => new THREE.Matrix4(), []);
  const focusView = useMemo(() => new THREE.Vector3(), []);
  const near = useMemo(() => nearBeads(store, ctx, nav), [store, ctx, nav, version]);
  const focusChain = useMemo(
    () => nav.stack.flatMap((f) => (f.level === 'overview' ? [] : [store.slotOf(f.id)])).filter((s): s is number => s !== undefined),
    [store, nav.stack, version],
  );
  // A focused entity labels its blooming entities first; its moments come with the rest.
  const neighbours = useMemo(() => {
    if (focusSlot === undefined) return new Int32Array();
    const all = store.neighbours(focusSlot);
    return store.node(focusSlot).kind === 'entity' ? all.filter((s) => store.node(s).kind === 'entity') : all;
  }, [store, focusSlot, version]);
  const textCache = useMemo(() => new Map<number, string>(), [store, version]);
  const thisYear = Number(ctx.today.slice(0, 4));
  const thisMonth = ctx.today.slice(0, 7);

  useFrame(() => {
    const m = shared.motion;
    if (!m.active) return;
    const k = ease(Math.min(1, (performance.now() - m.t0) / THEME.motionMs));
    const { cur, target } = shared;
    for (let i = 0; i < cur.length; i++) cur[i] = m.from[i]! + (target[i]! - m.from[i]!) * k;
    shared.dirty.nodesPos = shared.dirty.edgesPos = true;
    if (k >= 1) m.active = false;
    else invalidate();
  }, -2);

  useFrame(() => {
    const now = performance.now();
    const verdict = frames.push(now);
    if (verdict) onAdapt.current(verdict.p90);
    onFrame.current?.(now);
    camera.updateMatrixWorld();
    viewProj.multiplyMatrices(camera.projectionMatrix, camera.matrixWorldInverse);
    // Focus softening: the focused node's view depth (0 = off); farther and nearer nodes soften in the shader.
    const fz = shared.uniforms.uFocusZ;
    if (quality.dof && focus.level === 'node' && focusSlot !== undefined) {
      focusView.fromArray(shared.cur, 3 * focusSlot).applyMatrix4(camera.matrixWorldInverse);
      fz.value = Math.max(0, -focusView.z);
    } else fz.value = 0;
    projectSlots(viewProj.elements, shared.cur, store.capacity, size.width, size.height, shared.projected);
    const text = (s: number) => {
      let t = textCache.get(s);
      if (t === undefined) textCache.set(s, (t = labelText(store.node(s), thisYear, thisMonth)));
      return t;
    };
    const picked = pickLabels({
      visible: (s) => shared.visible(s),
      projected: shared.projected,
      importance: shared.imp,
      hovered: shared.hovered,
      focused: focusChain,
      neighbours,
      near,
      text,
      budget: LABEL_BUDGET,
    });
    shared.onLabels?.(picked);
  }, -1);

  const oldestAge = ctx.days.length ? Math.max(0, ageOf(ctx.days[ctx.days.length - 1]!, ctx.today)) : 0;

  return (
    <>
      <Arm uniforms={shared.uniforms} oldestAge={oldestAge} />
      <Edges shared={shared} version={version} />
      <Nodes shared={shared} version={version} />
      <CameraRig
        shared={shared}
        nav={nav}
        dispatch={p.dispatch}
        reduced={reduced}
        positionOf={(id) => positionOf(shared, ctx, id)}
        radius={spiralRadius(ctx)}
      />
      <Effects quality={quality} />
    </>
  );
}

/** Day beads within two days of the time cursor, and the week or month holding it (labelled first). */
function nearBeads(store: GraphStore, ctx: NavContext, nav: NavState): number[] {
  const out: number[] = [];
  for (const k of ctx.days) {
    const a = ageOf(k, ctx.today);
    if (Math.abs(a - nav.timeAge) > 2) continue;
    const day = ctx.focusOf(k);
    const s = day && store.slotOf(day.id);
    if (s !== undefined && s !== null) out.push(s);
    for (let p = day && ctx.parentOf(day.id); p; p = ctx.parentOf(p.id)) {
      const ps = store.slotOf(p.id);
      if (ps !== undefined && !out.includes(ps)) out.push(ps);
    }
  }
  return out;
}

/** Plain-text labels over the canvas, moved per rendered frame through refs (React renders only when the set changes). */
function LabelLayer({ shared, today }: { shared: SceneShared; today: string }) {
  const thisYear = Number(today.slice(0, 4));
  const [slots, setSlots] = useState<number[]>([]);
  const els = useRef(new Map<number, HTMLSpanElement>());

  const place = () => {
    for (const [s, el] of els.current) {
      const x = shared.projected[3 * s]!;
      const y = shared.projected[3 * s + 1]!;
      el.style.transform = `translate3d(${Math.round(x + 10)}px, ${Math.round(y - 9)}px, 0)`;
    }
  };

  useEffect(() => {
    shared.onLabels = (picked) => {
      setSlots((prev) => (prev.length === picked.length && prev.every((s, i) => s === picked[i]) ? prev : picked));
      place();
    };
    return () => {
      shared.onLabels = null;
    };
  }, [shared]);
  useLayoutEffect(place, [slots]);

  return (
    <div className="graph-labels" aria-hidden="true">
      {slots.map((s) => {
        const n = shared.store.node(s) as StoreNode | undefined;
        if (!n) return null;
        return (
          <span
            key={s}
            className="plain label"
            dir="auto"
            ref={(el) => {
              if (el) els.current.set(s, el);
              else els.current.delete(s);
            }}
          >
            {labelText(n, thisYear, today.slice(0, 7))}
          </span>
        );
      })}
    </div>
  );
}
