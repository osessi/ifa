import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import type { StoreNode } from './store';
import { TEXT_MAX, displayText } from './text';

/** At most this many labels at a time (DOM text, spec §12). */
export const LABEL_BUDGET = 48;
const CHAR_PX = 7;
const BOX_H = 18;
/** Labels sit to the right of their node. */
const OFFSET_X = 10;

/**
 * Which slots get a label this frame, in priority order: the hovered node, the focus chain, the focus's
 * neighbours by importance, the day beads near the time cursor, then the most important on screen. A label
 * whose box overlaps one already chosen is dropped. `projected` is screen x, y (px) and depth (0..1) per slot.
 */
export function pickLabels(o: {
  visible: (slot: number) => boolean;
  projected: Float32Array;
  importance: Float32Array;
  hovered: number | null;
  focused: number[];
  neighbours: Int32Array;
  near: number[];
  text: (slot: number) => string;
  budget: number;
}): number[] {
  const { projected: p } = o;
  const boxes: number[] = [];
  const out: number[] = [];
  const taken = new Set<number>();
  const onScreen = (s: number) => {
    const d = p[3 * s + 2]!;
    return d >= 0 && d <= 1 && o.visible(s);
  };
  const tryAdd = (s: number) => {
    if (out.length >= o.budget || taken.has(s) || !onScreen(s)) return;
    taken.add(s);
    const x0 = p[3 * s]! + OFFSET_X;
    const x1 = x0 + CHAR_PX * o.text(s).length;
    const y0 = p[3 * s + 1]! - BOX_H / 2;
    const y1 = y0 + BOX_H;
    for (let b = 0; b < boxes.length; b += 4) {
      if (x0 < boxes[b + 1]! && x1 > boxes[b]! && y0 < boxes[b + 3]! && y1 > boxes[b + 2]!) return;
    }
    boxes.push(x0, x1, y0, y1);
    out.push(s);
  };
  const byImportance = (slots: Iterable<number>) => [...slots].sort((a, b) => o.importance[b]! - o.importance[a]!);

  if (o.hovered !== null) tryAdd(o.hovered);
  o.focused.forEach(tryAdd);
  byImportance(o.neighbours).forEach(tryAdd);
  o.near.forEach(tryAdd);
  if (out.length < o.budget) {
    const rest: number[] = [];
    for (let s = 0; s < o.importance.length; s++) if (!taken.has(s) && onScreen(s)) rest.push(s);
    for (const s of byImportance(rest)) {
      if (out.length >= o.budget) break;
      tryAdd(s);
    }
  }
  return out;
}

/**
 * Screen position of the first `count` slots of `positions` through the column-major view-projection `m`:
 * x, y in px (origin top-left) and depth in [0, 1], or depth −1 behind the camera.
 */
export function projectSlots(m: ArrayLike<number>, positions: Float32Array, count: number, w: number, h: number, out: Float32Array): void {
  for (let s = 0; s < count; s++) {
    const x = positions[3 * s]!;
    const y = positions[3 * s + 1]!;
    const z = positions[3 * s + 2]!;
    const cw = m[3]! * x + m[7]! * y + m[11]! * z + m[15]!;
    if (cw <= 1e-6) {
      out[3 * s + 2] = -1;
      continue;
    }
    const cx = (m[0]! * x + m[4]! * y + m[8]! * z + m[12]!) / cw;
    const cy = (m[1]! * x + m[5]! * y + m[9]! * z + m[13]!) / cw;
    const cz = (m[2]! * x + m[6]! * y + m[10]! * z + m[14]!) / cw;
    out[3 * s] = (cx * 0.5 + 0.5) * w;
    out[3 * s + 1] = (0.5 - cy * 0.5) * h;
    out[3 * s + 2] = cz * 0.5 + 0.5;
  }
}

/** The visible slot nearest `(x, y)` within `maxPx` (CPU picking: no GPU readback). */
export function nearestSlot(projected: Float32Array, count: number, visible: (slot: number) => boolean, x: number, y: number, maxPx: number): number | null {
  let best: number | null = null;
  let d2 = maxPx * maxPx;
  for (let s = 0; s < count; s++) {
    const d = projected[3 * s + 2]!;
    if (d < 0 || d > 1) continue;
    const dx = projected[3 * s]! - x;
    const dy = projected[3 * s + 1]! - y;
    const e = dx * dx + dy * dy;
    if (e <= d2 && visible(s)) [best, d2] = [s, e];
  }
  return best;
}

const DATE = /^\d{4}-\d{2}-\d{2}$/;
const dayFmt = new Intl.DateTimeFormat('fr-FR', { weekday: 'long', day: 'numeric', timeZone: 'UTC' });
const dayMonthFmt = new Intl.DateTimeFormat('fr-FR', { day: 'numeric', month: 'long', timeZone: 'UTC' });
const monthFmt = new Intl.DateTimeFormat('fr-FR', { month: 'long', timeZone: 'UTC' });
const monthYearFmt = new Intl.DateTimeFormat('fr-FR', { month: 'long', year: 'numeric', timeZone: 'UTC' });

/**
 * A node's label: « mardi 14 », « semaine du 12 » (« semaine du 9 mars » outside `thisMonth`, `YYYY-MM`),
 * « octobre » for the beads, else its own (plain) label.
 */
export function labelText(n: StoreNode, thisYear: number, thisMonth = ''): string {
  if (n.kind === 'month' && /^\d{4}-\d{2}$/.test(n.label)) {
    const at = Date.parse(`${n.label}-01T00:00:00Z`);
    return (Number(n.label.slice(0, 4)) === thisYear ? monthFmt : monthYearFmt).format(at);
  }
  if (n.kind === 'summary' && DATE.test(n.label)) {
    const at = Date.parse(`${n.label}T00:00:00Z`);
    if (n.subkind !== 'week') return dayFmt.format(at);
    // Out of the current month, a week names its month (« semaine du 9 mars »).
    const day = n.label.slice(0, 7) === thisMonth ? String(Number(n.label.slice(8))) : dayMonthFmt.format(at);
    return fmt(fr.graph.weekOf, { day });
  }
  return displayText(n.label, TEXT_MAX.label);
}
