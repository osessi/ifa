import type { GraphNode, MemoryRecord } from '@ifa/protocol';
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { useMemo } from 'react';
import { benchCore } from '../graph/bench/bench';
import { GraphView, type Overview } from '../graph/hud/GraphView';

/** Gallery sizes of the memory graph: the young memory the owner found bare (three days), and a full one. */
export const GRAPH_SAMPLES = {
  few: { entities: 5, episodes: 8, days: 3 },
  many: { entities: 600, episodes: 6_000, days: 365 },
} as const;

const day = (ms: number) => new Date(ms).toISOString().slice(0, 10);

/** The side panel's record for a synthetic node (invented text only). */
function recordOf(n: GraphNode): MemoryRecord {
  const id = n.id.slice(n.id.indexOf(':') + 1);
  const common = { importance: n.importance, effectiveImportance: n.importance, pinned: n.pinned, localOnly: n.localOnly };
  if (n.kind === 'entity') return { kind: 'entity', id, entityKind: n.subkind as 'person', name: n.label, aliases: [], firstSeenAt: n.firstAt, lastSeenAt: n.lastAt, mentionCount: 3, ...common };
  if (n.kind === 'episode')
    return { kind: 'episode', id, ts: n.firstAt, endedAt: n.lastAt, source: n.subkind as 'conversation', title: n.label, content: 'Un échange inventé pour la galerie.', tainted: false, extraction: 'done', conversationId: null, compacted: false, ...common };
  return { kind: 'summary', id, period: n.subkind === 'week' ? 'week' : 'day', periodStart: day(n.firstAt), periodEnd: day(n.lastAt), content: 'Un résumé inventé pour la galerie.', stats: { conversations: 2, newFacts: 1, activity: [] }, localOnly: false, model: null, createdAt: n.lastAt };
}

/**
 * The graph window over a synthetic memory (the bench's fake core: no brain, no lock; the side panel reads made-up
 * records of the same nodes). `fan` opens on the most mentioned entity's fan (B), as a click on it would.
 */
export function GraphSample({ size, view }: { size: keyof typeof GRAPH_SAMPLES; view: Overview | 'fan' }) {
  const core = useMemo(() => {
    const c = benchCore(GRAPH_SAMPLES[size]);
    const invoke: typeof c.invoke = async (cmd, args) => {
      if (cmd === 'graph_focus_take' && view === 'fan') return { id: 'entity:n0' };
      if (cmd === 'memory_get') {
        const p = args?.params as { kind: string; id: string };
        const page = (await c.invoke('memory_graph', { params: { ids: [`${p.kind}:${p.id}`] } })) as { nodes: GraphNode[] };
        return { record: recordOf(page.nodes[0]!), facts: [], episodes: [], entities: [] };
      }
      // The other reads (lists, merge proposals) come from the gallery's fixtures.
      if (cmd.startsWith('memory_') && cmd !== 'memory_graph') return tauriInvoke(cmd, args);
      return c.invoke(cmd, args);
    };
    return { invoke, listen: c.listen };
  }, [size, view]);
  return <GraphView invoke={core.invoke} listen={core.listen} overview={view === 'fan' ? 'constellation' : view} />;
}
