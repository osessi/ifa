/** A rectangle in the window's CSS pixels (the core's `graph_keepout` shape). */
export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface HudLayout {
  inspector: Rect;
  timeline: Rect;
  search: Rect;
  filters: Rect;
  breadcrumb: Rect;
  /** « Aperçu des données »: switches the overview between the constellation and the ring. */
  toggle: Rect;
}

const M = 16;
const GAP = 8;
/** The Overlay title bar: the traffic lights and the window's drag strip sit above this line, the HUD below it. */
export const TITLE_BAR = 32;
const INSPECTOR = 340;
const TIMELINE = 64;
/** Below this width the inspector overlays the scene and the bars use the whole width. */
const NARROW = 960;
/** A bar cut to the side of the keep-out keeps at least this width, else it moves above or below it. */
const MIN_BAR = 160;
const BREADCRUMB = { width: 720, height: 32 };
const TOGGLE = { width: 180, height: 32 };
const SEARCH = { width: 360, height: 36 };
const FILTERS = { width: 760, height: 28 };

const right = (r: Rect) => r.x + r.width;
const bottom = (r: Rect) => r.y + r.height;
const empty = (r: Rect): Rect => ({ x: r.x, y: r.y, width: 0, height: 0 });

/** Overlap with a positive area. */
export function intersects(a: Rect, b: Rect): boolean {
  return a.width > 0 && a.height > 0 && b.width > 0 && b.height > 0 && a.x < right(b) && b.x < right(a) && a.y < bottom(b) && b.y < bottom(a);
}

/** A bar out of the keep-out: slid sideways within `[lo, hi]`, else cut beside it, else moved below or above it. */
function clearBar(r: Rect, k: Rect | null, lo: number, hi: number, h: number): Rect {
  if (!k || !intersects(r, k)) return r;
  const options: Rect[] = [
    { ...r, x: right(k) + GAP },
    { ...r, x: k.x - GAP - r.width },
  ].filter((c) => c.x >= lo && right(c) <= hi);
  if (options[0]) return options[0];
  const cuts = [
    { ...r, width: k.x - GAP - r.x },
    { ...r, x: right(k) + GAP, width: right(r) - right(k) - GAP },
  ].filter((c) => c.width >= MIN_BAR);
  if (cuts.length) return cuts.reduce((a, b) => (b.width > a.width ? b : a));
  const below = { ...r, y: bottom(k) + GAP };
  if (bottom(below) <= h - M) return below;
  const above = { ...r, y: k.y - GAP - r.height };
  return above.y >= TITLE_BAR ? above : empty(r);
}

/** The inspector column out of the keep-out: cut to the taller part above or below it. */
function clearColumn(r: Rect, k: Rect | null): Rect {
  if (!k || !intersects(r, k)) return r;
  const above = { ...r, height: k.y - GAP - r.y };
  const below = { ...r, y: bottom(k) + GAP, height: bottom(r) - bottom(k) - GAP };
  const best = above.height >= below.height ? above : below;
  return best.height > 0 ? best : empty(r);
}

/**
 * Where the HUD goes in a `win` window: the inspector (340 px, full height) on the side opposite the keep-out (the
 * orb and Legba's bubble; right by default), the timeline along the bottom, breadcrumb (with the view toggle at the
 * other end of its row), search and type filters at the top; no rect enters the keep-out. Without the inspector
 * (`withInspector` false: the overview), the bars use the whole width.
 */
export function layoutHud(win: { w: number; h: number }, keepout: Rect | null, withInspector = true): HudLayout {
  const { w, h } = win;
  const side = keepout && keepout.x + keepout.width / 2 > w / 2 ? 'left' : 'right';
  const inspector = clearColumn({ x: side === 'right' ? w - M - INSPECTOR : M, y: TITLE_BAR, width: INSPECTOR, height: h - TITLE_BAR - M }, keepout);
  const wide = withInspector && w >= NARROW;
  const lo = wide && side === 'left' ? M + INSPECTOR + M : M;
  const hi = wide && side === 'right' ? w - M - INSPECTOR - M : w - M;
  const band = hi - lo;
  const bar = (y: number, size: { width: number; height: number }) =>
    clearBar({ x: lo, y, width: Math.min(size.width, band), height: size.height }, keepout, lo, hi, h);
  const toggle = clearBar({ x: hi - TOGGLE.width, y: TITLE_BAR, ...TOGGLE }, keepout, lo, hi, h);
  const breadcrumb = bar(TITLE_BAR, { ...BREADCRUMB, width: Math.min(BREADCRUMB.width, band - TOGGLE.width - GAP) });
  const search = bar(TITLE_BAR + BREADCRUMB.height + GAP, SEARCH);
  const filters = bar(TITLE_BAR + BREADCRUMB.height + SEARCH.height + 2 * GAP, FILTERS);
  const timeline = bar(h - M - TIMELINE, { width: band, height: TIMELINE });
  return { inspector, timeline, search, filters, breadcrumb, toggle };
}

/** A rect as absolute CSS. */
export const place = (r: Rect) => ({ left: r.x, top: r.y, width: r.width, height: r.height });
