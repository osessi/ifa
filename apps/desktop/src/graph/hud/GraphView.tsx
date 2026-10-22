import '../graph.css';
import type { ForgetTarget, MemoryItemKind } from '@ifa/protocol';
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState, type ComponentType, type CSSProperties } from 'react';
import fr from '../../i18n/fr.json';
import { BenchOverlay } from '../bench/BenchOverlay';
import type { BenchStats } from '../bench/bench';
import { keyToAction } from '../input';
import type { Tier } from '../quality';
import { placeAll, runLayout } from '../layout';
import { initialNav, navContext, navReduce, type NavAction, type NavContext } from '../nav';
import type { GraphCanvasProps } from '../scene/GraphCanvas';
import { GraphSource, type GraphChange, type GraphFocus } from '../source';
import { dayKeyOf } from '../spiral';
import { GraphStore, TIER_BUDGET } from '../store';
import { HUD_VARS, typeSize } from '../theme';
import { Breadcrumb } from './Breadcrumb';
import { EmptyState } from './EmptyState';
import { layoutHud, place, type Rect } from './hudLayout';
import { Inspector, type Call } from './Inspector';
import { LockScreen } from './LockScreen';
import { SearchField } from './SearchField';
import { Timeline, type TimeFilter } from './Timeline';
import { ALL_GROUPS, TypeFilter, maskOf, type TypeGroup } from './TypeFilter';

type Invoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
type Listen = (event: string, cb: (e: { payload: unknown }) => void) => Promise<() => void>;

const t = fr.graph;
const TZ = Intl.DateTimeFormat().resolvedOptions().timeZone;
/** Float days wide enough for "everything" in the shader's time filter. */
const ALL_TIME = 1e9;

// The scene (three.js) loads with the graph view only, and never under tests.
const DefaultScene = lazy(() => import('../scene/GraphCanvas').then((m) => ({ default: m.GraphCanvas })));
const defaultListen: Listen = (event, cb) => getCurrentWebviewWindow().listen(event, cb);
const defaultInvoke: Invoke = (cmd, args) => tauriInvoke(cmd, args);

class Locked extends Error {}
const isLocked = (e: unknown) => e instanceof Locked || e === 'locked' || e === 'refused';

/**
 * Aido-Hwedo, the graph window: owns the store, its source, the navigation and the HUD around the scene. The
 * memory lock clears everything at once; the HUD never enters the orb's keep-out.
 */
export function GraphView({
  invoke = defaultInvoke,
  listen = defaultListen,
  Scene = DefaultScene,
  budget = TIER_BUDGET.low,
  bench,
}: {
  invoke?: Invoke;
  listen?: Listen;
  Scene?: ComponentType<GraphCanvasProps>;
  budget?: { nodes: number; edges: number };
  /** Dev bench only: shows its overlay and feeds it. */
  bench?: BenchStats;
}) {
  // shortcut: the low tier's budget on every machine; the owner bench (Task 12) decides whether `high` loads more.
  const store = useMemo(() => new GraphStore(budget), [budget]);
  const [forcedTier, setForcedTier] = useState<Tier | null>(null);
  const [version, setVersion] = useState(0);
  const [today, setToday] = useState(() => dayKeyOf(Date.now(), TZ));
  const [nav, setNav] = useState(initialNav);
  const [locked, setLocked] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [keepout, setKeepout] = useState<Rect | null>(null);
  const [cpuArch, setCpuArch] = useState<string | null>(null);
  const [win, setWin] = useState(() => ({ w: window.innerWidth, h: window.innerHeight }));
  const [groups, setGroups] = useState<Set<TypeGroup>>(() => new Set(ALL_GROUPS));
  const [time, setTime] = useState<TimeFilter>(null);
  const [inspectorTick, setInspectorTick] = useState(0);
  const [hidden, setHidden] = useState(() => document.hidden);
  const [positions, setPositions] = useState<Float32Array>(() => new Float32Array(3 * store.capacity));

  const source = useRef<GraphSource | null>(null);
  const ready = useRef<Promise<void>>(Promise.resolve());
  const ranged = useRef(false);
  const stage = useRef<HTMLDivElement>(null);
  const hud = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const todayRef = useRef(today);
  todayRef.current = today;
  const navRef = useRef(nav);
  navRef.current = nav;
  const lockedRef = useRef(locked);
  lockedRef.current = locked;

  // The reducer's context, rebuilt when the store or the day changed (also between renders: a focus event
  // dispatches right after its lookup landed).
  const ctxCache = useRef<{ v: number; today: string; ctx: NavContext } | null>(null);
  const getCtx = useCallback(
    (day = todayRef.current) => {
      const c = ctxCache.current;
      if (c && c.v === store.version && c.today === day) return c.ctx;
      const ctx = navContext(store, day, TZ);
      ctxCache.current = { v: store.version, today: day, ctx };
      return ctx;
    },
    [store],
  );
  const dispatch = useCallback((a: NavAction) => setNav((s) => navReduce(s, a, getCtx())), [getCtx]);
  const updated = useCallback(() => setVersion(store.version), [store]);

  const lock = useCallback(() => {
    store.clear();
    setLocked(true);
    setLoaded(false);
    setNotice(null);
    setNav(initialNav());
    setVersion(store.version);
  }, [store]);
  const fail = useCallback((e: unknown) => (isLocked(e) ? lock() : setNotice(t.loadFailed)), [lock]);

  const call = useMemo<Call>(
    () =>
      async <T,>(cmd: string, params?: Record<string, unknown>) => {
        source.current?.keepalive();
        try {
          return (await invoke(cmd, params === undefined ? undefined : { params })) as T;
        } catch (e) {
          if (isLocked(e)) throw new Locked();
          throw e;
        }
      },
    [invoke],
  );

  // A period from search, the timeline or the agent: fly there, then load what it holds.
  const jump = useCallback(
    async (range: { from: number; to: number }) => {
      dispatch({ type: 'jumpTo', range });
      ranged.current = true;
      await source.current?.focusRange(range);
    },
    [dispatch],
  );
  const pick = useCallback(
    async (id: string) => {
      await source.current?.ensure([id]);
      dispatch({ type: 'select', id });
    },
    [dispatch],
  );
  // Stable, so the search's debounce is not restarted by every render (the inspector uses it too).
  const onPick = useCallback((id: string) => void pick(id).catch(fail), [pick, fail]);
  const onSearchJump = useCallback((r: { from: number; to: number }) => void jump(r).catch(fail), [jump, fail]);
  const onFocus = useRef<(f: GraphFocus) => void>(() => undefined);
  onFocus.current = (f) => {
    void ready.current
      .then(() => ('id' in f ? pick(f.id) : jump(f.range)))
      .catch(fail);
  };

  // Gone from the memory (forgotten anywhere, merged, or missing after a reload): out of the navigation; the
  // inspector fetches again when the change may concern it.
  const onChanged = useRef<(c: GraphChange) => void>(() => undefined);
  onChanged.current = ({ removed, touched }) => {
    for (const id of removed) dispatch({ type: 'deleted', id });
    const top = navRef.current.stack[navRef.current.stack.length - 1]!;
    if (removed.length || touched === null || (top.level !== 'overview' && touched.includes(top.id))) setInspectorTick((n) => n + 1);
  };

  // The source: events, the focus kept for a new window, then the first load.
  useEffect(() => {
    const src = new GraphSource({ invoke, listen, store, onUpdate: updated, onLocked: lock, onFocus: (f) => onFocus.current(f), onChanged: (c) => onChanged.current(c) });
    source.current = src;
    let live = true;
    const first = src.start().then(() => src.load());
    ready.current = first.catch(() => undefined);
    first.then(
      () => live && setLoaded(true),
      (e) => live && fail(e),
    );
    return () => {
      live = false;
      src.dispose();
    };
  }, [invoke, listen, store, updated, lock, fail]);

  // Keep-out (orb + bubble), the CPU for the quality tier, the window's size.
  useEffect(() => {
    let dead = false;
    let un: (() => void) | undefined;
    invoke('graph_keepout').then((r) => !dead && setKeepout((r as Rect | null) ?? null), () => undefined);
    invoke('graph_cpu_arch').then((r) => !dead && setCpuArch(typeof r === 'string' ? r : null), () => undefined);
    void listen('graph-keepout', (e) => setKeepout((e.payload as Rect | null) ?? null)).then((u) => (dead ? u() : (un = u)));
    const onResize = () => setWin({ w: window.innerWidth, h: window.innerHeight });
    const onVisibility = () => setHidden(document.hidden);
    window.addEventListener('resize', onResize);
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      dead = true;
      un?.();
      window.removeEventListener('resize', onResize);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [invoke, listen]);

  // Positions: the spiral (pure), then the light entity force in the worker, re-run when the store or the day changes.
  // A hidden or minimised window ends the worker; showing it again re-runs the layout.
  useEffect(() => {
    const t0 = performance.now();
    const pos = new Float32Array(3 * store.capacity);
    placeAll(store, today, TZ, pos);
    setPositions(pos);
    const timed = () => bench?.layout(performance.now() - t0);
    if (hidden || typeof Worker === 'undefined') return timed();
    const movable = new Uint8Array(store.capacity);
    const sizes = new Float32Array(store.capacity);
    let entities = 0;
    for (const s of store.live()) {
      if (store.node(s).kind === 'entity') {
        movable[s] = 1;
        entities++;
      }
      sizes[s] = typeSize(store.buffers.typeIndex[s]!, store.buffers.importance[s]!) / 2;
    }
    if (entities === 0) return timed();
    return runLayout({ positions: pos.slice(), anchors: pos.slice(), movable, sizes }, (p, done) => {
      setPositions(p);
      if (done) timed();
    });
  }, [store, version, today, hidden, bench]);

  // Keyboard, and every input keeps the unlock alive.
  useEffect(() => {
    const touch = () => source.current?.keepalive();
    const onKey = (e: KeyboardEvent) => {
      touch();
      if (lockedRef.current || document.querySelector('dialog[open]')) return;
      const a = keyToAction(e, navRef.current);
      if (!a) return;
      e.preventDefault();
      if (a === 'search') search.current?.focus();
      else if (a === 'hud') {
        if (hud.current?.contains(document.activeElement)) stage.current?.focus();
        else hud.current?.querySelector<HTMLElement>('input, button:not([disabled]), [tabindex="0"]')?.focus();
      } else dispatch(a);
    };
    window.addEventListener('keydown', onKey);
    window.addEventListener('pointerdown', touch);
    window.addEventListener('wheel', touch, { passive: true });
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('pointerdown', touch);
      window.removeEventListener('wheel', touch);
    };
  }, [dispatch]);

  const onMidnight = useCallback(
    (next: string) => {
      // The old day travels with the action: the context may already be the new day's.
      dispatch({ type: 'rebase', from: todayRef.current, today: next });
      setToday(next);
    },
    [dispatch],
  );

  const onDeleted = useCallback(
    (target: ForgetTarget, id: string) => {
      if (target.kind !== 'activity') store.applyChanged({ kinds: [target.kind as MemoryItemKind], upserted: [], deleted: [id], full: false });
      setVersion(store.version);
      dispatch({ type: 'deleted', id });
    },
    [store, dispatch],
  );

  const onTimeFilter = useCallback(
    (f: TimeFilter) => {
      setTime(f);
      // Back to the whole period after a loaded selection: load everything again.
      if (f === null && ranged.current) {
        ranged.current = false;
        source.current?.load().catch(fail);
      }
    },
    [fail],
  );
  const onSettle = useCallback(
    (range: { from: number; to: number }) => {
      ranged.current = true;
      source.current?.focusRange(range).catch(fail);
    },
    [fail],
  );

  const unlock = async () => {
    try {
      const r = (await invoke('graph_open')) as { opened?: boolean } | null;
      if (!r?.opened) return false;
    } catch {
      return false;
    }
    setLocked(false);
    source.current
      ?.load()
      .then(() => setLoaded(true))
      .catch(fail);
    return true;
  };

  const ctx = getCtx(today);
  const filter = useMemo(() => ({ mask: maskOf(groups), from: time?.from ?? -ALL_TIME, to: time?.to ?? ALL_TIME }), [groups, time]);
  const layout = layoutHud(win, keepout);

  return (
    <div className="graph-view" style={HUD_VARS as CSSProperties}>
      <div className="graph-drag" data-tauri-drag-region="" />
      <div className="graph-stage-wrap" ref={stage} tabIndex={0} data-graph-stage="" aria-label={t.stage}>
        <Suspense fallback={null}>
          <Scene
            store={store}
            version={version}
            positions={positions}
            nav={nav}
            ctx={ctx}
            filter={filter}
            timeZone={TZ}
            dispatch={dispatch}
            onMidnight={onMidnight}
            cpuArch={cpuArch}
            forceTier={forcedTier}
            onQuality={bench && ((q, tier) => bench.setQuality(q, tier))}
            onFrame={bench && ((now) => bench.frame(now))}
          />
        </Suspense>
      </div>
      {locked ? (
        <LockScreen onUnlock={unlock} />
      ) : (
        <div className="graph-hud" ref={hud} role="region" aria-label={t.hud}>
          <Breadcrumb stack={nav.stack} store={store} today={today} dispatch={dispatch} style={place(layout.breadcrumb)} />
          <SearchField call={call} inputRef={search} onPick={onPick} onJump={onSearchJump} onFail={fail} style={place(layout.search)} />
          <TypeFilter on={groups} onChange={setGroups} style={place(layout.filters)} />
          <Timeline ctx={ctx} nav={nav} dispatch={dispatch} onFilter={onTimeFilter} onSettle={onSettle} style={place(layout.timeline)} />
          {nav.inspectorOpen && nav.stack.length > 1 && (
            <Inspector nav={nav} ctx={ctx} store={store} timeZone={TZ} call={call} dispatch={dispatch} onPick={onPick} refresh={inspectorTick} onDeleted={onDeleted} onFail={fail} style={place(layout.inspector)} />
          )}
          {notice && (
            <p className="graph-notice" role="status" style={{ left: layout.timeline.x, top: layout.timeline.y - 40 }}>
              {notice}
            </p>
          )}
          {loaded && store.nodeCount === 0 && <EmptyState />}
          {/* DEV first: a production build drops the overlay's code. */}
          {import.meta.env.DEV && bench && <BenchOverlay stats={bench} store={store} forced={forcedTier} onForce={setForcedTier} />}
        </div>
      )}
    </div>
  );
}
