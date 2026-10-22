import { useEffect, useReducer } from 'react';
import type { Tier } from '../quality';
import type { GraphStore } from '../store';
import type { BenchStats } from './bench';

const ms = (v: number | null | undefined) => (v === null || v === undefined ? '–' : `${v.toFixed(1)} ms`);

/** Dev bench only (not shipped UI, so not translated): live numbers for the owner's bench and tier buttons. */
export function BenchOverlay({ stats, store, forced, onForce }: { stats: BenchStats; store: GraphStore; forced: Tier | null; onForce: (t: Tier | null) => void }) {
  const [, rerender] = useReducer((n: number) => n + 1, 0);
  useEffect(() => {
    stats.onChange = rerender;
    return () => {
      stats.onChange = null;
    };
  }, [stats]);
  const p = stats.percentiles();
  const q = stats.quality;
  const heap = (performance as Performance & { memory?: { usedJSHeapSize: number } }).memory?.usedJSHeapSize;
  return (
    <div className="graph-bench" data-testid="bench">
      <div>tier {q ? q.tier : '–'}{forced ? ' (forced)' : ''}</div>
      <div>{q ? `dpr ${q.q.dpr} · bloom ${q.q.bloom} · dof ${q.q.dof ? 'on' : 'off'} · msaa ${q.q.msaa} · budget ×${q.q.budgetScale.toFixed(2)}` : 'quality –'}</div>
      <div>frame p50 {ms(p?.p50)} · p90 {ms(p?.p90)}</div>
      <div>layout {ms(stats.layoutMs)}</div>
      <div>heap {heap === undefined ? '– (use Web Inspector)' : `${Math.round(heap / 1_048_576)} MB`}</div>
      <div>nodes {store.nodeCount} · edges {store.edgeCount}</div>
      <div className="graph-bench-tiers">
        {(['low', 'high', null] as const).map((t) => (
          <button key={String(t)} type="button" aria-pressed={forced === t} onClick={() => onForce(t)}>
            {t ?? 'auto'}
          </button>
        ))}
      </div>
    </div>
  );
}
