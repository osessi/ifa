import '../graph.css';
import type { ForgetTarget, MemoryItemKind } from '@ifa/protocol';
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import fr from '../../i18n/fr.json';
import { BenchOverlay } from '../bench/BenchOverlay';
import type { BenchStats } from '../bench/bench';
import { ALL_GROUPS, maskOf, type TypeGroup } from '../groups';
import { keyToAction } from '../input';
import { initialNav, navContext, navReduce, type NavAction, type NavContext } from '../nav';
import { GraphSource, type GraphChange, type GraphFocus } from '../source';
import { dayKeyOf, msUntilNextMidnight } from '../days';
import { GraphStore, TIER_BUDGET } from '../store';
import { HUD_VARS } from '../theme';
import { Constellation } from '../views/Constellation';
import { Faisceau } from '../views/Faisceau';
import { Opon, type MonthFilter } from '../views/Opon';
import { Breadcrumb, crumbLabel } from './Breadcrumb';
import { EmptyState } from './EmptyState';
import { layoutHud, place, type Rect } from './hudLayout';
import { ForgetDialog } from './ForgetDialog';
import { Inspector, type Call } from './Inspector';
import { LockScreen } from './LockScreen';
import { SearchField } from './SearchField';
import { Timeline, type TimeFilter } from './Timeline';
import { TypeFilter } from './TypeFilter';

type Invoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
type Listen = (event: string, cb: (e: { payload: unknown }) => void) => Promise<() => void>;

const t = fr.graph;
const TZ = Intl.DateTimeFormat().resolvedOptions().timeZone;
/** Float days wide enough for "everything" in the shader's time filter. */
const ALL_TIME = 1e9;

/** Below this height (the demo's frame) the views keep the stage to themselves: no chips, no timeline. */
const ROOMY = 480;
const M = 16;
const defaultListen: Listen = (event, cb) => getCurrentWebviewWindow().listen(event, cb);
const defaultInvoke: Invoke = (cmd, args) => tauriInvoke(cmd, args);

class Locked extends Error {}
const isLocked = (e: unknown) => e instanceof Locked || e === 'locked' || e === 'refused';

/** Which overview shows: the constellation (default) or the « Aperçu des données » ring. */
export type Overview = 'constellation' | 'ring';

/**
 * The memory graph window: owns the store, its source, the navigation and the HUD around the three views (the
 * constellation and the ring for the overview, the fan for a focus). The memory lock clears everything at once;
 * the HUD never enters the orb's keep-out.
 */
export function GraphView({
  invoke = defaultInvoke,
  listen = defaultListen,
  budget = TIER_BUDGET.low,
  overview: initialOverview = 'constellation',
  bench,
}: {
  invoke?: Invoke;
  listen?: Listen;
  budget?: { nodes: number; edges: number };
  /** The overview to open on (the gallery shows both). */
  overview?: Overview;
  /** Dev bench only: shows its overlay and feeds it. */
  bench?: BenchStats;
}) {
  // shortcut: the low tier's budget on every machine; the owner bench decides whether `high` loads more.
  const store = useMemo(() => new GraphStore(budget), [budget]);
  const [version, setVersion] = useState(0);
  const [today, setToday] = useState(() => dayKeyOf(Date.now(), TZ));
  const [nav, setNav] = useState(initialNav);
  const [overview, setOverview] = useState<Overview>(initialOverview);
  const [preview, setPreview] = useState<string | null>(null);
  const [fanGroup, setFanGroup] = useState<TypeGroup | null>(null);
  const [locked, setLocked] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [keepout, setKeepout] = useState<Rect | null>(null);
  const [size, setSize] = useState(() => ({ w: window.innerWidth, h: window.innerHeight }));
  const [groups, setGroups] = useState<Set<TypeGroup>>(() => new Set(ALL_GROUPS));
  const [time, setTime] = useState<TimeFilter>(null);
  const [month, setMonth] = useState<MonthFilter>(null);
  const [inspectorTick, setInspectorTick] = useState(0);
  const [forget, setForget] = useState<{ target: ForgetTarget; id: string } | null>(null);

  const source = useRef<GraphSource | null>(null);
  const ready = useRef<Promise<void>>(Promise.resolve());
  const ranged = useRef(false);
  const view = useRef<HTMLDivElement>(null);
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
    setPreview(null);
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

  // A period from search, the timeline or the agent: go there, then load what it holds.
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
      setPreview(null);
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
    setPreview((p) => (p !== null && removed.includes(p) ? null : p));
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

  // Keep-out (orb + bubble), and the view's own size (the window's, or its frame in the demo and the gallery).
  useEffect(() => {
    let dead = false;
    let un: (() => void) | undefined;
    invoke('graph_keepout').then((r) => !dead && setKeepout((r as Rect | null) ?? null), () => undefined);
    void listen('graph-keepout', (e) => setKeepout((e.payload as Rect | null) ?? null)).then((u) => (dead ? u() : (un = u)));
    const measure = () => {
      const r = view.current?.getBoundingClientRect();
      setSize(r && r.width > 0 ? { w: r.width, h: r.height } : { w: window.innerWidth, h: window.innerHeight });
    };
    measure();
    const ro = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    if (ro && view.current) ro.observe(view.current);
    window.addEventListener('resize', measure);
    return () => {
      dead = true;
      un?.();
      ro?.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, [invoke, listen]);

  // One timer, for the next local midnight; none while the window is hidden.
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const arm = () => {
      if (timer) clearTimeout(timer);
      timer = null;
      if (document.hidden) return;
      const now = Date.now();
      const day = dayKeyOf(now, TZ);
      if (day !== todayRef.current) return onMidnight(day);
      timer = setTimeout(arm, msUntilNextMidnight(now, TZ) + 1_000);
    };
    arm();
    document.addEventListener('visibilitychange', arm);
    return () => {
      if (timer) clearTimeout(timer);
      document.removeEventListener('visibilitychange', arm);
    };
  }, [today]);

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

  function onMidnight(next: string) {
    // The old day travels with the action: the context may already be the new day's.
    dispatch({ type: 'rebase', from: todayRef.current, today: next });
    setToday(next);
  }

  const onDeleted = useCallback(
    (target: ForgetTarget, id: string) => {
      if (target.kind !== 'activity') store.applyChanged({ kinds: [target.kind as MemoryItemKind], upserted: [], deleted: [id], full: false });
      setVersion(store.version);
      setPreview((p) => (p === id ? null : p));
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
  // « Demander à Ifa »: the id only, on the owner's click; the core and the brain do the rest (the label is untrusted).
  const askIfa = (id: string) => void invoke('agent_ask_about', { id }).catch(() => setNotice(t.ask.failed));
  const switchOverview = () => {
    setOverview((o) => (o === 'ring' ? 'constellation' : 'ring'));
    setMonth(null);
    onTimeFilter(null);
  };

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
  const top = nav.stack[nav.stack.length - 1]!;
  const topId = top.level === 'overview' ? null : top.id;
  // A new focus (or back to an earlier one) drops the item shown beside the fan.
  useEffect(() => setPreview(null), [topId]);
  // The control that opened or left a view unmounts with it: the keyboard lands on the stage, not on <body>.
  const firstView = useRef(true);
  useEffect(() => {
    if (firstView.current) return void (firstView.current = false);
    const a = document.activeElement;
    if (!a || a === document.body) stage.current?.focus({ preventScroll: true });
  }, [topId, overview]);
  const mode = top.level !== 'overview' ? 'faisceau' : overview;
  const mask = useMemo(() => maskOf(groups), [groups]);
  const span = mode === 'ring' ? month : time;
  const filter = { mask, from: span?.from ?? -ALL_TIME, to: span?.to ?? ALL_TIME };
  const roomy = size.h >= ROOMY;
  const layout = layoutHud(size, keepout, mode !== 'constellation');
  const showInspector = mode === 'faisceau' && nav.inspectorOpen;
  // The views' free part of the stage: below the top bars, above the timeline, beside the side panel.
  const topY = roomy ? layout.filters.y + layout.filters.height + 12 : layout.search.y + layout.search.height + 8;
  const bottomY = roomy && mode === 'constellation' ? layout.timeline.y - 12 : size.h - M;
  const side = mode === 'constellation' || (mode === 'faisceau' && !showInspector) ? null : layout.inspector;
  const leftX = side && side.x < size.w / 2 ? side.x + side.width + M : M;
  const rightX = side && side.x >= size.w / 2 ? side.x - M : size.w - M;
  const area = { x: leftX, y: topY, w: Math.max(0, rightX - leftX), h: Math.max(0, bottomY - topY) };
  const panel = { x: layout.inspector.x, y: layout.inspector.y, w: layout.inspector.width, h: layout.inspector.height };
  // A day without its summary has no memory node to ask about.
  const askId = [preview, topId].find((id) => id && /^(entity|episode|summary):/.test(id)) ?? null;
  const previewFocus = preview ? (ctx.focusOf(preview) ?? { level: 'node' as const, id: preview }) : undefined;

  return (
    <div className="graph-view" ref={view} style={HUD_VARS as CSSProperties}>
      <div className="graph-drag" data-tauri-drag-region="" />
      <div
        className="graph-stage-wrap"
        ref={stage}
        tabIndex={0}
        data-graph-stage=""
        data-view={mode}
        data-focus={top.level === 'overview' ? 'overview' : top.id}
        data-age={nav.timeAge}
        data-nodes={store.nodeCount}
        aria-label={t.stage}
      >
        {!locked && mode === 'constellation' && (
          <Constellation
            store={store}
            version={version}
            mask={mask}
            time={filter}
            size={size}
            area={area}
            onPick={onPick}
            onLayout={bench && ((ms) => bench.layout(ms))}
            onFrame={bench && ((now) => bench.frame(now))}
          />
        )}
        {!locked && mode === 'ring' && (
          <Opon
            store={store}
            version={version}
            filter={filter}
            area={area}
            panel={panel}
            month={month}
            onMonth={setMonth}
            onPick={onPick}
            onAsk={askIfa}
            onForget={(target, id) => setForget({ target, id })}
          />
        )}
        {!locked && top.level !== 'overview' && (
          <Faisceau
            store={store}
            version={version}
            ctx={ctx}
            focusId={top.id}
            title={crumbLabel(top, store, today)}
            area={area}
            preview={preview}
            onPreview={(id) => {
              setPreview(id);
              dispatch({ type: 'inspect' });
            }}
            onGroup={setFanGroup}
          />
        )}
      </div>
      {locked ? (
        <LockScreen onUnlock={unlock} />
      ) : (
        <div className="graph-hud" ref={hud} role="region" aria-label={t.hud}>
          <Breadcrumb stack={nav.stack} store={store} today={today} tail={mode === 'faisceau' && fanGroup ? t.types[fanGroup] : null} dispatch={dispatch} style={place(layout.breadcrumb)} />
          {mode !== 'faisceau' && (
            <button type="button" className="g-btn graph-toggle" aria-pressed={mode === 'ring'} onClick={switchOverview} style={place(layout.toggle)}>
              {t.overview}
            </button>
          )}
          <SearchField call={call} inputRef={search} onPick={onPick} onJump={onSearchJump} onFail={fail} style={place(layout.search)} />
          {roomy && mode !== 'faisceau' && <TypeFilter on={groups} onChange={setGroups} style={place(layout.filters)} />}
          {roomy && mode === 'constellation' && <Timeline ctx={ctx} nav={nav} dispatch={dispatch} filter={time} onFilter={onTimeFilter} onSettle={onSettle} style={place(layout.timeline)} />}
          {showInspector && (
            <Inspector
              nav={nav}
              focus={previewFocus}
              ctx={ctx}
              store={store}
              timeZone={TZ}
              call={call}
              dispatch={dispatch}
              onPick={onPick}
              refresh={inspectorTick}
              onDeleted={onDeleted}
              onFail={fail}
              action={
                <>
                  {askId && (
                    <button type="button" className="gi-btn" onClick={() => askIfa(askId)}>
                      {t.ask.button}
                    </button>
                  )}
                  {preview && (
                    <button type="button" className="gi-btn gi-btn-primary" onClick={() => onPick(preview)}>
                      {t.fan.center}
                    </button>
                  )}
                </>
              }
              style={place(layout.inspector)}
            />
          )}
          {forget && <ForgetDialog confirm={forget} call={call} onClose={() => setForget(null)} onDeleted={onDeleted} onFail={fail} />}
          {notice && (
            <p className="graph-notice" role="status" style={{ left: layout.timeline.x, top: layout.timeline.y - 40 }}>
              {notice}
            </p>
          )}
          {loaded && store.nodeCount === 0 && <EmptyState />}
          {/* DEV first: a production build drops the overlay's code. */}
          {import.meta.env.DEV && bench && <BenchOverlay stats={bench} store={store} />}
        </div>
      )}
    </div>
  );
}
