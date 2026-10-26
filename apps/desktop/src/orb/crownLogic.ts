/**
 * When the orb's crown of buttons opens and folds. It opens only when the pointer rests ON the orb
 * (its sphere plus a few pixels) for a short dwell, or at once on a click; a pointer passing near
 * the orb or crossing it quickly never opens it. Open, it stays while the pointer is on the orb, the
 * buttons or the corridor between them, and folds shortly after the pointer leaves; never while the
 * orb is being dragged.
 */

/** Sphere radius in CSS px: the orb is drawn at radius 1 in a ±1.2 view of its 160 px window. */
export const ORB_RADIUS_PX = 80 / 1.2;
/** A few millimetres around the sphere still count as on the orb. */
export const ORB_HIT_PX = ORB_RADIUS_PX + 7;
/** Inside this distance an open crown stays: orb, buttons, labels and the corridor between (half
 * the open window, `CROWN_INSET` in `window.rs`). */
export const CROWN_KEEP_PX = 170;
/** A button's radius and hit slack, and its label box (`window.rs`, `index.css`). */
export const CROWN_BUTTON_R = 22;
const CROWN_HIT_SLACK = 4;
const LABEL_W = 96;
const LABEL_H = 16;
const LABEL_GAP = 3;
/** A press-and-drag whose release never arrives no longer blocks the crown after this. */
export const DRAG_STUCK_MS = 10_000;

/** One button, from the orb's centre (y down), as the core lays them out (`orb_crown`). */
export interface CrownItem {
  x: number;
  y: number;
  labelAbove: boolean;
}
/** Talk, today, settings, memory, meeting recording. */
export type CrownLayout = readonly [CrownItem, CrownItem, CrownItem, CrownItem, CrownItem];

const item = (deg: number, r: number): CrownItem => {
  const a = (deg * Math.PI) / 180;
  const y = r * Math.sin(a);
  return { x: r * Math.cos(a), y, labelAbove: y < -30 };
};
/** The cross, with room all round (the core turns it away from screen edges). */
export const CROSS_LAYOUT: CrownLayout = [item(-90, 100), item(-18, 100), item(54, 100), item(126, 100), item(198, 100)];

/**
 * The pointer at (dx, dy) is on the orb or, with the crown open, on a button or its label: there
 * the orb window takes clicks; elsewhere they go to the apps behind (`on_orb_shape` in `window.rs`).
 */
export function onShape(dx: number, dy: number, crown: CrownLayout | null): boolean {
  if (Math.hypot(dx, dy) <= ORB_HIT_PX) return true;
  return (crown ?? []).some((it) => {
    if (Math.hypot(dx - it.x, dy - it.y) <= CROWN_BUTTON_R + CROWN_HIT_SLACK) return true;
    const half = Math.max(LABEL_W / 2, CROWN_BUTTON_R);
    const label = LABEL_GAP + LABEL_H;
    const [top, bottom] = it.labelAbove ? [it.y - CROWN_BUTTON_R - label, it.y + CROWN_BUTTON_R] : [it.y - CROWN_BUTTON_R, it.y + CROWN_BUTTON_R + label];
    return dx >= it.x - half && dx <= it.x + half && dy >= top && dy <= bottom;
  });
}
/** Pointer rest on the orb before the crown opens. */
export const DWELL_MS = 200;
/** Grace after the pointer leaves an open crown. */
export const FOLD_MS = 300;

export interface Crown {
  readonly open: boolean;
  /** Opened by a click or a key: only a click, Escape, an action or a press elsewhere folds it. */
  readonly pinned: boolean;
  /** Pointer at (dx, dy) CSS px from the orb's centre; `buttons`: the pressed mouse buttons. */
  move(dx: number, dy: number, buttons?: number): void;
  /** The pointer left the orb window. */
  leave(): void;
  /** Left button pressed on the orb: a drag may start. */
  press(): void;
  /** Left button released: `moved`, the orb was dragged (then the crown folds); else a click. */
  release(moved: boolean): void;
  /** Enter or Space on the focused orb: like a click. */
  activate(): void;
  /** Escape, an action chosen, the window lost focus (also ends a drag that never ended). */
  fold(): void;
  dispose(): void;
}

export function createCrown(onChange: (open: boolean) => void): Crown {
  let open = false;
  let pinned = false;
  let dragging = false;
  let dwell: ReturnType<typeof setTimeout> | undefined;
  let leaving: ReturnType<typeof setTimeout> | undefined;
  let stuck: ReturnType<typeof setTimeout> | undefined;

  const clear = () => {
    clearTimeout(dwell);
    clearTimeout(leaving);
    dwell = leaving = undefined;
  };
  const endDrag = () => {
    dragging = false;
    clearTimeout(stuck);
    stuck = undefined;
  };
  const set = (next: boolean, pin = false) => {
    clear();
    pinned = next && pin;
    if (next === open) return;
    open = next;
    onChange(open);
  };
  const toggle = () => (open && pinned ? set(false) : set(true, true));

  return {
    get open() {
      return open;
    },
    get pinned() {
      return pinned;
    },
    move(dx, dy, buttons) {
      // No button down any more: the release was lost (macOS may swallow it after a window drag).
      if (dragging && buttons === 0) endDrag();
      if (dragging) return;
      const d = Math.hypot(dx, dy);
      if (!open) {
        if (d <= ORB_HIT_PX) dwell ??= setTimeout(() => set(true), DWELL_MS);
        else {
          clearTimeout(dwell);
          dwell = undefined;
        }
        return;
      }
      if (d <= CROWN_KEEP_PX || pinned) {
        clearTimeout(leaving);
        leaving = undefined;
      } else leaving ??= setTimeout(() => set(false), FOLD_MS);
    },
    leave() {
      clearTimeout(dwell);
      dwell = undefined;
      if (open && !pinned) leaving ??= setTimeout(() => set(false), FOLD_MS);
    },
    press() {
      dragging = true;
      clearTimeout(dwell);
      dwell = undefined;
      clearTimeout(stuck);
      stuck = setTimeout(endDrag, DRAG_STUCK_MS);
    },
    release(moved) {
      endDrag();
      if (moved) set(false);
      else toggle();
    },
    activate: toggle,
    fold: () => {
      endDrag();
      set(false);
    },
    dispose: () => {
      clear();
      endDrag();
    },
  };
}
