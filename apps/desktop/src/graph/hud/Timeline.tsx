import { useEffect, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from 'react';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import { toDay } from '../filters';
import type { NavAction, NavContext, NavState } from '../nav';
import { ageOf, ageOfArc, arcOf } from '../days';
import { useA11y } from '../../theme/theme';

const t = fr.graph.timeline;
const DAY_MS = 86_400_000;
const SETTLE_MS = 400;
const REPLAY_MS = 20_000;
const DRAG_PX = 4;
const BINS = 60;
const STILL_STEPS = 10;
/** Without a selection, the last week of bars is lit. */
const RECENT = 7;

const addDays = (key: string, n: number) => new Date(Date.parse(`${key}T00:00:00Z`) + n * DAY_MS).toISOString().slice(0, 10);

/** Local midnights `[from, to)` of a `YYYY-MM-DD` (the machine's zone). */
export function localDay(key: string): { from: number; to: number } {
  const [y, m, d] = key.split('-').map(Number) as [number, number, number];
  return { from: new Date(y, m - 1, d).getTime(), to: new Date(y, m - 1, d + 1).getTime() };
}

/** « il y a 2 ans », « il y a 3 mois », « il y a 5 semaines », « il y a 4 jours ». */
export function agoText(days: number): string {
  const pick = (forms: string[], n: number) => fmt(forms[n > 1 ? 1 : 0]!, { n });
  if (days < 14) return pick(t.ago.days, Math.max(1, days));
  if (days < 61) return pick(t.ago.weeks, Math.round(days / 7));
  if (days < 730) return pick(t.ago.months, Math.round(days / 30.4));
  return pick(t.ago.years, Math.round(days / 365.25));
}

/** A filter in float days (`toDay`), or null for everything. */
export type TimeFilter = { from: number; to: number } | null;

/**
 * The timeline under the constellation: today on the left, the oldest day on the right, recent days wider
 * (`arcOf`), a histogram of what happened. A click moves the time cursor; a drag selects a period (shown at
 * once, loaded after 400 ms still); « Rejouer » grows the memory from its first day to today in 20 s (Esc or
 * any drag stops it), in ten still steps when animations are reduced.
 */
export function Timeline(p: {
  ctx: NavContext;
  nav: NavState;
  dispatch: (a: NavAction) => void;
  /** The window's time filter: the selection shown is read from it, so it survives a trip to the fan. */
  filter: TimeFilter;
  onFilter: (f: TimeFilter) => void;
  onSettle: (range: { from: number; to: number }) => void;
  style?: CSSProperties;
}) {
  const { ctx, nav, onFilter, onSettle } = p;
  const today = ctx.today;
  const oldest = Math.max(7, ctx.days.length ? ageOf(ctx.days[ctx.days.length - 1]!, today) : 0);
  const span = arcOf(oldest);
  const frac = (age: number) => Math.min(1, Math.max(0, arcOf(Math.max(0, age)) / span));
  const track = useRef<HTMLDivElement>(null);
  const [sel, setSel] = useState<[number, number] | null>(null);
  const [replaying, setReplaying] = useState(false);
  const drag = useRef<{ x: number; age: number; moved: boolean } | null>(null);
  const still = useA11y().reduceMotion;

  const ageAt = (clientX: number) => {
    const r = track.current!.getBoundingClientRect();
    return Math.round(ageOfArc(Math.min(1, Math.max(0, (clientX - r.left) / Math.max(1, r.width))) * span));
  };
  const filterOf = ([a, b]: [number, number]) => {
    const newer = Math.min(a, b);
    const older = Math.max(a, b);
    return { from: localDay(addDays(today, -older)).from, to: localDay(addDays(today, -newer)).to };
  };

  // A selection shows at once; it loads once the owner stops moving it.
  useEffect(() => {
    if (!sel) return;
    const r = filterOf(sel);
    onFilter({ from: toDay(r.from), to: toDay(r.to) });
    const timer = setTimeout(() => onSettle(r), SETTLE_MS);
    return () => clearTimeout(timer);
  }, [sel?.[0], sel?.[1]]);

  // Replay: one animation frame at a time, only while it runs.
  useEffect(() => {
    if (!replaying) return;
    const t0 = performance.now();
    let frame = 0;
    const tick = () => {
      const raw = Math.min(1, (performance.now() - t0) / REPLAY_MS);
      const k = still ? Math.ceil(raw * STILL_STEPS) / STILL_STEPS : raw;
      const age = Math.round(oldest * (1 - k));
      onFilter({ from: -1e9, to: toDay(localDay(addDays(today, -age)).to) });
      if (k < 1) frame = requestAnimationFrame(tick);
      else setReplaying(false);
    };
    frame = requestAnimationFrame(tick);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setReplaying(false);
    };
    window.addEventListener('keydown', onKey, true);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener('keydown', onKey, true);
      onFilter(null);
    };
  }, [replaying, still]);

  const down = (e: ReactPointerEvent<HTMLDivElement>) => {
    setReplaying(false);
    e.currentTarget.setPointerCapture?.(e.pointerId);
    drag.current = { x: e.clientX, age: ageAt(e.clientX), moved: false };
  };
  const move = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    if (!d.moved && Math.abs(e.clientX - d.x) < DRAG_PX) return;
    d.moved = true;
    setSel([d.age, ageAt(e.clientX)]);
  };
  const up = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    drag.current = null;
    if (d && !d.moved) p.dispatch({ type: 'scrub', delta: ageAt(e.clientX) - nav.timeAge });
  };

  // The histogram of what is loaded: the days with content summed into even bins (a stub where nothing happened).
  const bins = new Array<number>(BINS).fill(0);
  for (const k of ctx.days) {
    const i = Math.min(BINS - 1, Math.floor(frac(ageOf(k, today)) * BINS));
    bins[i]! += Math.max(1, ctx.childrenOf(ctx.focusOf(k)?.id ?? k).length);
  }
  const most = Math.max(1, ...bins);
  // Ages back from the filter's local midnights (`filterOf` in reverse); a replay's filter is not a selection.
  const todayDay = toDay(localDay(today).from);
  const shown = p.filter && !replaying ? [Math.round(todayDay - p.filter.to) + 1, Math.round(todayDay - p.filter.from)] : null;
  const selFrac = shown && [frac(Math.min(...shown)), frac(Math.max(...shown))];
  const lit = (i: number) => (selFrac ? (i + 1) / BINS > selFrac[0]! && i / BINS < selFrac[1]! : i / BINS < frac(RECENT));

  return (
    <div className="graph-timeline" style={p.style} role="group" aria-label={t.label}>
      <button type="button" className="gl-btn" onClick={() => p.dispatch({ type: 'today' })}>
        {t.today}
      </button>
      <div className="gl-body">
        <div
          ref={track}
          className="gl-track"
          role="slider"
          tabIndex={0}
          aria-label={t.label}
          aria-valuemin={0}
          aria-valuemax={oldest}
          aria-valuenow={Math.round(nav.timeAge)}
          aria-valuetext={nav.timeAge < 1 ? t.today : agoText(Math.round(nav.timeAge))}
          onPointerDown={down}
          onPointerMove={move}
          onPointerUp={up}
          onPointerCancel={() => (drag.current = null)}
          onKeyDown={(e) => {
            const delta = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
            if (!delta) return;
            e.preventDefault();
            e.stopPropagation();
            p.dispatch({ type: 'scrub', delta: delta * (e.shiftKey ? 7 : 1) });
          }}
        >
          <svg className="gl-hist" viewBox={`0 0 ${BINS * 10} 40`} preserveAspectRatio="none" aria-hidden="true">
            {bins.map((n, i) => {
              const h = n ? 6 + (34 * n) / most : 2;
              return <rect key={i} className={n && lit(i) ? 'is-lit' : undefined} x={i * 10 + 1.5} width={7} y={40 - h} height={h} rx={1.5} />;
            })}
          </svg>
          {selFrac && <div className="gl-sel" style={{ left: `${selFrac[0]! * 100}%`, width: `${(selFrac[1]! - selFrac[0]!) * 100}%` }} aria-hidden="true" />}
          <div className="gl-cursor" style={{ left: `${frac(nav.timeAge) * 100}%` }} aria-hidden="true" />
        </div>
        <div className="gl-ends" aria-hidden="true">
          <span>{t.today}</span>
          <span>{agoText(oldest)}</span>
        </div>
      </div>
      {shown && (
        <button
          type="button"
          className="gl-btn"
          onClick={() => {
            setSel(null);
            onFilter(null);
          }}
        >
          {t.all}
        </button>
      )}
      <button type="button" className="gl-btn gl-replay" aria-pressed={replaying} onClick={() => {
          setSel(null);
          setReplaying((r) => !r);
        }}>
        {replaying ? t.stop : t.replay}
      </button>
    </div>
  );
}
