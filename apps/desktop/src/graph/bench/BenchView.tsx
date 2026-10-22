import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { useMemo } from 'react';
import { GraphView } from '../hud/GraphView';
import { TIER_BUDGET } from '../store';
import { BenchStats, benchCore, type BenchParams } from './bench';

/** Dev bench: the graph window over a synthetic memory (no brain, no lock), with its overlay. */
export function BenchView({ params }: { params: BenchParams }) {
  const core = useMemo(() => benchCore(params, (cmd) => tauriInvoke(cmd)), [params]);
  const stats = useMemo(() => new BenchStats(), []);
  return <GraphView invoke={core.invoke} listen={core.listen} budget={TIER_BUDGET.high} bench={stats} />;
}
