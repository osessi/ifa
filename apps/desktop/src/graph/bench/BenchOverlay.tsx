import { useEffect, useReducer } from 'react';
import type { GraphStore } from '../store';
import type { BenchStats } from './bench';

const ms = (v: number | null | undefined) => (v === null || v === undefined ? '–' : `${v.toFixed(1)} ms`);

/** Dev bench only (not shipped UI, so not translated): live numbers for the owner's bench. */
export function BenchOverlay({ stats, store }: { stats: BenchStats; store: GraphStore }) {
  const [, rerender] = useReducer((n: number) => n + 1, 0);
  useEffect(() => {
    stats.onChange = rerender;
    return () => {
      stats.onChange = null;
    };
  }, [stats]);
  const p = stats.percentiles();
  const heap = (performance as Performance & { memory?: { usedJSHeapSize: number } }).memory?.usedJSHeapSize;
  return (
    <div className="graph-bench" data-testid="bench">
      <div>frame p50 {ms(p?.p50)} · p90 {ms(p?.p90)}</div>
      <div>layout {ms(stats.layoutMs)}</div>
      <div>heap {heap === undefined ? '– (use Web Inspector)' : `${Math.round(heap / 1_048_576)} MB`}</div>
      <div>nodes {store.nodeCount} · edges {store.edgeCount}</div>
    </div>
  );
}
