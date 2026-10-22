import { ENTITY_KINDS, type GraphEdge, type GraphNode } from '@ifa/protocol';

const DAY_MS = 86_400_000;
/** The synthetic "today" (UTC days, so the output never depends on the machine). */
const END = Date.UTC(2026, 9, 21);
const NAMES = ['Awa', 'Koffi', 'Jean-Christophe Dupont', 'Cotonou', 'Projet Ifa', 'Marché Dantokpa', 'Porto-Novo', 'Ouidah'];

/** mulberry32: small deterministic generator. */
function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4_294_967_296;
  };
}

const key = (ms: number) => new Date(ms).toISOString().slice(0, 10);
const edge = (kind: GraphEdge['kind'], source: string, target: string, at: number, weight = 1): GraphEdge => ({
  id: `${kind}:${source.slice(source.indexOf(':') + 1)}:${target.slice(target.indexOf(':') + 1)}`,
  kind,
  source,
  target,
  label: null,
  weight,
  firstAt: at,
  lastAt: at,
  validFrom: null,
  validTo: null,
  factId: null,
});

/**
 * A deterministic synthetic memory for tests and the dev bench: episodes spread over the last `days` days, one day
 * summary per active day and one week summary per active week (both `summarizes` their episodes), entities mentioned
 * with a power law (a few very often, most rarely). Invented labels only.
 */
export function synthGraph(o: { entities: number; episodes: number; days: number; seed: number }): { nodes: GraphNode[]; edges: GraphEdge[] } {
  const r = rng(o.seed);
  const nodes: GraphNode[] = [];
  const edges: GraphEdge[] = [];
  const span = Array.from({ length: o.entities }, () => ({ first: Infinity, last: -Infinity }));
  const days = new Map<number, string[]>();

  for (let i = 0; i < o.episodes; i++) {
    const day = END - Math.floor(r() * o.days) * DAY_MS;
    const ts = day + Math.floor(r() * 20 * 3_600_000);
    const id = `episode:e${i}`;
    nodes.push({
      id,
      kind: 'episode',
      subkind: r() < 0.8 ? 'conversation' : r() < 0.5 ? 'remember' : 'capture',
      label: `Échange ${i} avec ${NAMES[i % NAMES.length]}`,
      firstAt: ts,
      lastAt: ts + Math.floor(r() * 3_600_000),
      importance: Math.round(r() * 1000) / 1000,
      pinned: r() < 0.01,
      localOnly: r() < 0.05,
    });
    (days.get(day) ?? days.set(day, []).get(day)!).push(id);
    const picked = new Set<number>();
    const count = 1 + Math.floor(r() * 3);
    for (let k = 0; k < count && o.entities > 0; k++) picked.add(Math.floor(o.entities * r() ** 3));
    for (const n of picked) {
      span[n]!.first = Math.min(span[n]!.first, ts);
      span[n]!.last = Math.max(span[n]!.last, ts);
      edges.push(edge('mention', id, `entity:n${n}`, ts, 1 + Math.floor(r() * 3)));
    }
  }

  span.forEach((s, n) => {
    const first = Number.isFinite(s.first) ? s.first : END - Math.floor(r() * o.days) * DAY_MS;
    nodes.push({
      id: `entity:n${n}`,
      kind: 'entity',
      subkind: ENTITY_KINDS[n % ENTITY_KINDS.length]!,
      label: `${NAMES[n % NAMES.length]} ${n}`,
      firstAt: first,
      lastAt: Math.max(first, s.last),
      importance: Math.round(r() * 1000) / 1000,
      pinned: false,
      localOnly: false,
    });
  });

  const weeks = new Map<number, string[]>();
  for (const [day, episodes] of [...days].sort((a, b) => a[0] - b[0])) {
    const id = `summary:d${key(day).replaceAll('-', '')}`;
    nodes.push({ id, kind: 'summary', subkind: 'day', label: key(day), firstAt: day, lastAt: day + DAY_MS, importance: 0.5, pinned: false, localOnly: false });
    for (const e of episodes) edges.push(edge('summarizes', id, e, day));
    const monday = day - ((new Date(day).getUTCDay() + 6) % 7) * DAY_MS;
    (weeks.get(monday) ?? weeks.set(monday, []).get(monday)!).push(...episodes);
  }
  for (const [monday, episodes] of weeks) {
    const id = `summary:w${key(monday).replaceAll('-', '')}`;
    nodes.push({ id, kind: 'summary', subkind: 'week', label: key(monday), firstAt: monday, lastAt: monday + 7 * DAY_MS, importance: 0.5, pinned: false, localOnly: false });
    for (const e of episodes) edges.push(edge('summarizes', id, e, monday));
  }
  return { nodes, edges };
}
