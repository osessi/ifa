import { ALL_GROUPS, TYPE_GROUPS, groupOfType, type TypeGroup } from './groups';
import { TYPE_INDEX } from './filters';
import { EMPTY_EDGE, type GraphStore } from './store';

/** The categories that always get a hub when their chip is on, even empty (so a young memory never looks bare). */
export const MAIN_GROUPS: readonly TypeGroup[] = ['person', 'organization', 'project', 'topic', 'place', 'moments'];

export interface Hub {
  group: TypeGroup;
  x: number;
  y: number;
  /** How many nodes the category holds (its lead included). */
  count: number;
  /** The category's most important node, drawn as the hub; null for an empty category. */
  lead: number | null;
}

export interface ConstellationLayout {
  cx: number;
  cy: number;
  hubs: Hub[];
  /** Placed slots (hubs' leads excluded), most important first within each cluster. */
  slots: number[];
  /** Per slot: x, y (NaN when not placed). */
  xy: Float32Array;
  /** Per slot: dot radius in px. */
  radius: Float32Array;
  /** Per slot: index in `hubs`, −1 when not placed. */
  hubOf: Int16Array;
  /** Placed slots per hub (same order as `hubs`). */
  members: number[][];
  /** Links between clusters (slot pairs), the heaviest first, at most `CROSS_MAX`. */
  cross: Int32Array;
}

export interface Area {
  x: number;
  y: number;
  w: number;
  h: number;
}

const GOLDEN = Math.PI * (3 - Math.sqrt(5));
/** Clusters are slightly flattened, as the window is wider than tall. */
const SQUASH = 0.82;
const HUB_GAP = 18;
const START_DEG = -150;
/** Faint links between clusters drawn at most (beyond, they only grey the sky and cost frames). */
export const CROSS_MAX = 4_000;

/** A cluster's radius for `n` nodes, compact for a few, at most `cap`. */
export const clusterRadius = (n: number, cap: number): number => (n === 0 ? 0 : Math.min(cap, 22 + 6.5 * Math.sqrt(n)));
/** A dot's radius for an importance in [0, 1]. */
export const dotRadius = (importance: number): number => 1.6 + importance * importance * 4.5;

const typesOf = (g: TypeGroup) => TYPE_GROUPS[g].map((t) => TYPE_INDEX[t]!);

/**
 * Constellation (the default view): one cluster per category around the owner, placed on an ellipse; each
 * cluster's most important node is its hub, the others spiral out of it by importance (sunflower pattern, so
 * thousands of nodes stay even and need no force simulation). Only the type mask changes the layout: time
 * filters hide nodes in place, so a replay grows the sky without moving it.
 */
export function layoutConstellation(store: GraphStore, mask: number, area: Area): ConstellationLayout {
  const n = store.capacity;
  const xy = new Float32Array(2 * n).fill(Number.NaN);
  const radius = new Float32Array(n);
  const hubOf = new Int16Array(n).fill(-1);
  const b = store.buffers;

  const buckets = new Map<TypeGroup, number[]>();
  for (const s of store.live()) {
    const t = b.typeIndex[s]!;
    if ((mask & (1 << t)) === 0) continue;
    const g = groupOfType(t);
    (buckets.get(g) ?? buckets.set(g, []).get(g)!).push(s);
  }
  const shown = ALL_GROUPS.filter((g) => buckets.has(g) || (MAIN_GROUPS.includes(g) && typesOf(g).some((t) => (mask & (1 << t)) !== 0)));

  const cx = area.x + area.w / 2;
  const cy = area.y + area.h / 2;
  const k = shown.length;
  const angleOf = (i: number) => ((START_DEG + (i * 360) / k) * Math.PI) / 180;
  // The closest pair of hubs, spread as wide as the area allows, bounds every cluster (no overlap).
  const cap0 = Math.max(40, Math.min(area.w, area.h) * 0.17);
  const ex = Math.max(60, area.w / 2 - 24 - cap0);
  const ey = Math.max(50, area.h / 2 - 30 - cap0 * SQUASH);
  let closest = Infinity;
  for (let i = 0; i < k && k > 1; i++) {
    const [a, b] = [angleOf(i), angleOf((i + 1) % k)];
    closest = Math.min(closest, Math.hypot(ex * (Math.cos(a) - Math.cos(b)), ey * (Math.sin(a) - Math.sin(b))));
  }
  const cap = Math.min(cap0, Math.max(30, closest / 2 - 10));
  const sizes = shown.map((g) => clusterRadius(Math.max(0, (buckets.get(g)?.length ?? 0) - 1), cap));
  const biggest = Math.max(0, ...sizes);
  // Neighbouring hubs keep their clusters apart; a few nodes keep them close to the owner.
  const need = k > 2 ? (biggest + HUB_GAP + 14) / Math.sin(Math.PI / k) : biggest + 90;
  const maxX = Math.max(60, area.w / 2 - biggest - 24);
  const maxY = Math.max(50, area.h / 2 - biggest * SQUASH - 30);
  const rx = Math.min(maxX, Math.max(130, need * 1.2));
  const ry = Math.min(maxY, Math.max(100, need * 0.85));

  const slots: number[] = [];
  const hubs = shown.map((group, i): Hub => {
    const a = angleOf(i);
    const hx = cx + rx * Math.cos(a);
    const hy = cy + ry * Math.sin(a);
    const list = (buckets.get(group) ?? []).sort((p, q) => b.importance[q]! - b.importance[p]! || p - q);
    const [lead, ...rest] = list;
    const r = sizes[i]!;
    // A dense cluster gets finer dots (about 7 px apart at full size), so thousands read as a nebula.
    const fine = rest.length ? Math.min(1, (r * Math.sqrt(Math.PI / rest.length)) / 7) : 1;
    rest.forEach((s, j) => {
      const gap = HUB_GAP * Math.max(0.7, fine);
      const d = gap + (r - gap) * Math.sqrt((j + 0.5) / rest.length);
      const t = j * GOLDEN + a;
      xy[2 * s] = hx + d * Math.cos(t);
      xy[2 * s + 1] = hy + d * Math.sin(t) * SQUASH;
      radius[s] = Math.max(0.6, dotRadius(b.importance[s]!) * fine);
      hubOf[s] = i;
      slots.push(s);
    });
    if (lead !== undefined) {
      xy[2 * lead] = hx;
      xy[2 * lead + 1] = hy;
      hubOf[lead] = i;
    }
    return { group, x: hx, y: hy, count: list.length, lead: lead ?? null };
  });
  const members = hubs.map((): number[] => []);
  for (const s of slots) members[hubOf[s]!]!.push(s);
  const between: number[] = [];
  for (let k = 0; k < b.edgeKind.length; k++) {
    if (b.edgeKind[k] === EMPTY_EDGE) continue;
    const [p, q] = [b.edgePairs[2 * k]!, b.edgePairs[2 * k + 1]!];
    if (hubOf[p] !== -1 && hubOf[q] !== -1 && hubOf[p] !== hubOf[q]) between.push(k);
  }
  if (between.length > CROSS_MAX) between.sort((p, q) => b.edgeWeight[q]! - b.edgeWeight[p]! || p - q).length = CROSS_MAX;
  const cross = new Int32Array(2 * between.length);
  between.forEach((k, i) => {
    cross[2 * i] = b.edgePairs[2 * k]!;
    cross[2 * i + 1] = b.edgePairs[2 * k + 1]!;
  });
  return { cx, cy, hubs, slots, xy, radius, hubOf, members, cross };
}

/** The placed slot under (x, y), within its dot plus a few pixels; null when none. */
export function hitConstellation(l: ConstellationLayout, x: number, y: number, visible: (slot: number) => boolean): number | null {
  let best: number | null = null;
  let bestD = Infinity;
  for (const s of l.slots) {
    if (!visible(s)) continue;
    const dx = l.xy[2 * s]! - x;
    const dy = l.xy[2 * s + 1]! - y;
    const d = dx * dx + dy * dy;
    const reach = Math.max(6, l.radius[s]! + 3);
    if (d <= reach * reach && d < bestD) [best, bestD] = [s, d];
  }
  return best;
}
