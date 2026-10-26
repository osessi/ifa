import type { Area } from './constellation';
import { isVisible } from './filters';
import { groupOfType, type TypeGroup } from './groups';
import type { GraphStore } from './store';

/** The ring's sectors, in order around the owner (summaries are time, not things: they stay off the ring). */
export const RING_GROUPS: readonly TypeGroup[] = ['person', 'organization', 'project', 'topic', 'place', 'moments', 'others'];

export interface Bead {
  slot: number;
  group: TypeGroup;
  /** Degrees, 0 = right, clockwise (screen y down). */
  angle: number;
  x: number;
  y: number;
  importance: number;
}

export interface Sector {
  group: TypeGroup;
  /** Every node of the category (the ring shows the most important ones). */
  count: number;
  shown: number;
  mid: number;
}

export interface OponLayout {
  cx: number;
  cy: number;
  /** Radii: beads, importance bars (start and full length), category chips, spokes' start, the owner's disc. */
  r: { node: number; bar0: number; barMax: number; cat: number; spoke: number; core: number };
  beads: Bead[];
  sectors: Sector[];
}

/** Arc length per bead: room for a line of label. */
const BEAD_PX = 18;
const MAX_STEP_DEG = 12;
/** Room outside the ring for the radial labels. */
const LABEL_ROOM = 140;

/**
 * `total` beads shared by `counts`, at least one per non-empty category, largest remainders first. Shares follow
 * the square root of the counts: thousands of moments still leave the people and projects a readable sector.
 */
export function apportion(counts: number[], total: number): number[] {
  const sum = counts.reduce((a, c) => a + c, 0);
  if (sum <= total) return [...counts];
  const out = counts.map((c): number => (c > 0 ? 1 : 0));
  let left = total - out.reduce((a, c) => a + c, 0);
  const weights = counts.map(Math.sqrt);
  const wsum = weights.reduce((a, w) => a + w, 0);
  const want = weights.map((w, i) => Math.max(0, (w * total) / wsum - out[i]!));
  for (const [i, w] of want.entries()) {
    const add = Math.min(Math.floor(w), counts[i]! - out[i]!, left);
    out[i]! += add;
    left -= add;
  }
  const order = want.map((w, i) => ({ i, f: w - Math.floor(w) })).sort((a, b) => b.f - a.f);
  for (const { i } of order) {
    if (left <= 0) break;
    if (out[i]! < counts[i]!) {
      out[i]!++;
      left--;
    }
  }
  return out;
}

/**
 * Opon, the data overview: the owner at the centre, one sector per category, one bead per node (the most
 * important ones when they would not fit), its importance as a radial bar. Beads keep a fixed step, so a few
 * nodes make compact sectors spread evenly instead of an almost empty circle.
 */
export function layoutOpon(store: GraphStore, filter: { mask: number; from: number; to: number }, area: Area): OponLayout {
  const cx = area.x + area.w / 2;
  const cy = area.y + area.h / 2;
  const node = Math.max(110, Math.min(area.w, area.h) / 2 - LABEL_ROOM);
  const r = { node, bar0: node * 0.6, barMax: node * 0.28, cat: node * 0.49, spoke: node * 0.42, core: node * 0.26 };

  const b = store.buffers;
  const lists = new Map<TypeGroup, number[]>(RING_GROUPS.map((g) => [g, []]));
  for (const s of store.live()) {
    const v = { typeIndex: b.typeIndex[s]!, firstDay: b.firstDay[s]!, lastDay: b.lastDay[s]! };
    if (!isVisible(v, filter)) continue;
    lists.get(groupOfType(v.typeIndex))?.push(s);
  }
  const groups = RING_GROUPS.filter((g) => lists.get(g)!.length > 0);
  const counts = groups.map((g) => lists.get(g)!.length);
  const shown = apportion(counts, Math.max(groups.length, Math.floor((2 * Math.PI * node) / BEAD_PX)));
  const total = shown.reduce((a, c) => a + c, 0);
  const step = total ? Math.min(MAX_STEP_DEG, (360 - 6 * groups.length) / total) : 0;
  const gap = groups.length ? (360 - total * step) / groups.length : 0;

  const beads: Bead[] = [];
  const sectors: Sector[] = [];
  let a = -90 + gap / 2;
  groups.forEach((group, i) => {
    const list = lists.get(group)!.sort((p, q) => b.importance[q]! - b.importance[p]! || p - q).slice(0, shown[i]);
    const start = a;
    // Within a sector, beads go by time (oldest first), so the ring reads like a calendar of each category.
    list.sort((p, q) => b.firstDay[p]! - b.firstDay[q]! || p - q);
    for (const slot of list) {
      const angle = a + step / 2;
      const rad = (angle * Math.PI) / 180;
      beads.push({ slot, group, angle, x: cx + node * Math.cos(rad), y: cy + node * Math.sin(rad), importance: b.importance[slot]! });
      a += step;
    }
    sectors.push({ group, count: counts[i]!, shown: shown[i]!, mid: (start + a) / 2 });
    a += gap;
  });
  return { cx, cy, r, beads, sectors };
}
