import type { AxNode } from '@ifa/protocol';

type Rect = AxNode['frame'];
/** One visible list row: its frame, its texts in reading order, and a node to aim a scroll at. */
export interface Row {
  id: number;
  frame: Rect;
  texts: string[];
}

export const ROW_TEXTS_MAX = 12;
export const ROW_TEXT_CHARS = 200;
/** Layout nodes that never form a line of their own (band mode). */
const LAYOUT_ROLES = new Set(['AXApplication', 'AXWindow', 'AXWebArea', 'AXScrollArea', 'AXGroup', 'AXList', 'AXTable', 'AXOutline', 'AXSplitGroup', 'AXToolbar']);

const centre = (f: Rect) => ({ x: f.x + f.w / 2, y: f.y + f.h / 2 });
const inside = (f: Rect, p: { x: number; y: number }) => p.x >= f.x && p.x < f.x + f.w && p.y >= f.y && p.y < f.y + f.h;
const readable = (n: AxNode) => !n.secure && !n.masked;
const hasText = (n: AxNode) => n.label.trim() !== '' || (n.value ?? '').trim() !== '';

function median(values: number[]): number {
  const s = [...values].sort((a, b) => a - b);
  return s.length === 0 ? 0 : s[Math.floor(s.length / 2)]!;
}

/** Nodes in lines (centres within half the median height), lines top to bottom, left to right inside. */
function bands(nodes: AxNode[]): AxNode[][] {
  const tol = median(nodes.map((n) => n.frame.h)) / 2;
  const lines: AxNode[][] = [];
  let top = -Infinity;
  for (const n of [...nodes].sort((a, b) => centre(a.frame).y - centre(b.frame).y)) {
    const y = centre(n.frame).y;
    if (lines.length === 0 || y - top > tol) {
      lines.push([]);
      top = y;
    }
    lines.at(-1)!.push(n);
  }
  return lines.map((l) => l.sort((a, b) => a.frame.x - b.frame.x));
}

/** Labels then values, trimmed, deduplicated, ≤ 12 texts of ≤ 200 chars. */
function textsOf(nodes: AxNode[]): string[] {
  const out: string[] = [];
  for (const line of bands(nodes)) {
    for (const n of line) {
      for (const raw of [n.label, n.value ?? '']) {
        const t = Array.from(raw.trim()).slice(0, ROW_TEXT_CHARS).join('');
        if (t && !out.includes(t)) out.push(t);
      }
    }
  }
  return out.slice(0, ROW_TEXTS_MAX);
}

function union(nodes: AxNode[]): Rect {
  const x = Math.min(...nodes.map((n) => n.frame.x));
  const y = Math.min(...nodes.map((n) => n.frame.y));
  const r = Math.max(...nodes.map((n) => n.frame.x + n.frame.w));
  const b = Math.max(...nodes.map((n) => n.frame.y + n.frame.h));
  return { x, y, w: r - x, h: b - y };
}

/**
 * Visible list rows of an accessibility tree. Containers are `AXRow` nodes and `AXCell` nodes not
 * inside an `AXRow`; a row's texts are those of the other nodes whose centre lies inside it.
 * With no container, rows are lines of text nodes. Secure and masked nodes are never read.
 */
export function rowsFromTree(nodes: readonly AxNode[]): Row[] {
  const axRows = nodes.filter((n) => n.role === 'AXRow');
  const cells = nodes.filter((n) => n.role === 'AXCell' && !axRows.some((r) => inside(r.frame, centre(n.frame))));
  const containers = [...axRows, ...cells];
  const texts = nodes.filter((n) => readable(n) && hasText(n));
  let rows: Row[];
  if (containers.length > 0) {
    rows = containers.map((c) => ({
      id: c.id,
      frame: c.frame,
      texts: textsOf(texts.filter((n) => n !== c && inside(c.frame, centre(n.frame)))),
    }));
  } else {
    rows = bands(texts.filter((n) => !LAYOUT_ROLES.has(n.role))).map((line) => ({ id: line[0]!.id, frame: union(line), texts: textsOf(line) }));
  }
  return rows.filter((r) => r.texts.length > 0).sort((a, b) => a.frame.y - b.frame.y || a.frame.x - b.frame.x);
}
