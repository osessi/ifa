/**
 * Zone capture geometry and the annotation model: the overlay's drag rectangle, and the marks
 * drawn over a capture (arrows, boxes, pen), in the image's own proportions so they render at
 * any size. Ported from Coucou `NotchBuddy/Sources/App/ScreenCapture.swift`
 * (`CaptureAnnotationView`: `Mark`, `arrow`, `draw`, line width; MIT, (c) 2026 Louis Raillé).
 */

export type Tool = 'arrow' | 'box' | 'pen';
export const TOOLS: readonly Tool[] = ['arrow', 'box', 'pen'];
export type Ink = 'red' | 'yellow' | 'blue' | 'white';
export const INKS: readonly Ink[] = ['red', 'yellow', 'blue', 'white'];

export type Pt = readonly [number, number];
/** A mark; points in the image's proportions, (0, 0) top left, (1, 1) bottom right. */
export interface Mark {
  tool: Tool;
  ink: Ink;
  points: Pt[];
}
export interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** Most points a pen stroke keeps (a long scribble stays light), and most marks. */
export const MAX_PEN_POINTS = 2000;
export const MAX_MARKS = 200;
/** A pen point closer than this to the last one (in proportions) adds nothing. */
const PEN_STEP = 0.002;

const clamp01 = (v: number) => (Number.isFinite(v) ? Math.min(1, Math.max(0, v)) : 0);
export const clampPt = (p: Pt): Pt => [clamp01(p[0]), clamp01(p[1])];

/** The rectangle between two corners, whichever way it was dragged. */
export function boxBetween(a: Pt, b: Pt): Box {
  return { x: Math.min(a[0], b[0]), y: Math.min(a[1], b[1]), w: Math.abs(b[0] - a[0]), h: Math.abs(b[1] - a[1]) };
}

/** A new mark at `p` (a press). */
export function startMark(tool: Tool, ink: Ink, p: Pt): Mark {
  const q = clampPt(p);
  return { tool, ink, points: [q, q] };
}

/** The mark as the pointer moves to `p`: the pen adds a point, an arrow or a box moves its end. */
export function extend(mark: Mark, p: Pt): Mark {
  const q = clampPt(p);
  if (mark.tool !== 'pen') return { ...mark, points: [mark.points[0]!, q] };
  const last = mark.points[mark.points.length - 1]!;
  if (Math.hypot(q[0] - last[0], q[1] - last[1]) < PEN_STEP || mark.points.length >= MAX_PEN_POINTS) return mark;
  return { ...mark, points: [...mark.points, q] };
}

/** A mark that draws nothing (a click with the arrow or the box). */
export function isEmpty(mark: Mark): boolean {
  const [a, b] = [mark.points[0]!, mark.points[mark.points.length - 1]!];
  const far = Math.hypot(b[0] - a[0], b[1] - a[1]) >= PEN_STEP;
  return mark.tool === 'box' ? !(Math.abs(b[0] - a[0]) >= PEN_STEP && Math.abs(b[1] - a[1]) >= PEN_STEP) : !far && mark.points.length <= 2;
}

/** The marks once the stroke ends (an empty one is dropped; at most `MAX_MARKS`). */
export function addMark(marks: readonly Mark[], mark: Mark): Mark[] {
  return isEmpty(mark) || marks.length >= MAX_MARKS ? [...marks] : [...marks, mark];
}

/** The last mark undone. */
export const undo = (marks: readonly Mark[]): Mark[] => marks.slice(0, -1);

export const serialise = (marks: readonly Mark[]): string => JSON.stringify(marks);

/** Marks read back; anything malformed is dropped, points clamped. */
export function parseMarks(text: string): Mark[] {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return [];
  }
  if (!Array.isArray(raw)) return [];
  const ok = (m: unknown): m is Mark => {
    const r = m as Mark;
    return (
      !!r &&
      TOOLS.includes(r.tool) &&
      INKS.includes(r.ink) &&
      Array.isArray(r.points) &&
      r.points.length >= 2 &&
      r.points.every((p) => Array.isArray(p) && p.length === 2 && p.every((v) => typeof v === 'number'))
    );
  };
  return raw
    .filter(ok)
    .slice(0, MAX_MARKS)
    .map((m) => ({ tool: m.tool, ink: m.ink, points: m.points.slice(0, MAX_PEN_POINTS).map(clampPt) }));
}

/** Line width for a picture `width` pixels wide (Coucou: 3, or a 300th of the width). */
export const lineWidthFor = (width: number) => Math.max(3, width / 300);

/** The two wings of an arrow's head at `b`, `head` long, 1/7 of a turn either side. */
export function arrowWings(a: Pt, b: Pt, head: number): [Pt, Pt] | null {
  if (Math.hypot(b[0] - a[0], b[1] - a[1]) <= head * 0.5) return null;
  const angle = Math.atan2(b[1] - a[1], b[0] - a[0]);
  const wing = (side: number): Pt => {
    const t = angle + Math.PI + side * (Math.PI / 7);
    return [b[0] + Math.cos(t) * head, b[1] + Math.sin(t) * head];
  };
  return [wing(-1), wing(1)];
}

/** Draws `marks` on a canvas of `w` × `h` pixels with `inks` (CSS colours of the tokens). */
export function drawMarks(ctx: CanvasRenderingContext2D, marks: readonly Mark[], w: number, h: number, lineWidth: number, inks: Record<Ink, string>): void {
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.lineWidth = lineWidth;
  for (const m of marks) {
    const pts = m.points.map(([x, y]): Pt => [x * w, y * h]);
    const [a, b] = [pts[0]!, pts[pts.length - 1]!];
    ctx.strokeStyle = inks[m.ink];
    ctx.beginPath();
    if (m.tool === 'box') {
      const r = boxBetween(a, b);
      ctx.roundRect(r.x, r.y, r.w, r.h, lineWidth * 1.5);
    } else if (m.tool === 'pen') {
      ctx.moveTo(a[0], a[1]);
      for (const p of pts.slice(1)) ctx.lineTo(p[0], p[1]);
    } else {
      ctx.moveTo(a[0], a[1]);
      ctx.lineTo(b[0], b[1]);
      const wings = arrowWings(a, b, lineWidth * 5);
      for (const wp of wings ?? []) {
        ctx.moveTo(b[0], b[1]);
        ctx.lineTo(wp[0], wp[1]);
      }
    }
    ctx.stroke();
  }
}
