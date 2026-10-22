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
/** Buttons centre distance from the orb's centre. */
export const CROWN_RING_PX = 100;
/** Inside this distance an open crown stays: orb, buttons (44 px), labels and the corridor between. */
export const CROWN_KEEP_PX = CROWN_RING_PX + 40;
/** Pointer rest on the orb before the crown opens. */
export const DWELL_MS = 200;
/** Grace after the pointer leaves an open crown. */
export const FOLD_MS = 300;

export interface Crown {
  readonly open: boolean;
  /** Pointer at (dx, dy) CSS px from the orb's centre. */
  move(dx: number, dy: number): void;
  /** The pointer left the orb window. */
  leave(): void;
  /** Left button pressed on the orb: a drag may start. */
  press(): void;
  /** Left button released: `moved`, the orb was dragged (then the crown folds); else a click. */
  release(moved: boolean): void;
  /** Enter or Space on the focused orb: like a click. */
  activate(): void;
  /** Escape, an action chosen, the window lost focus. */
  fold(): void;
  dispose(): void;
}

export function createCrown(onChange: (open: boolean) => void): Crown {
  let open = false;
  let pinned = false;
  let dragging = false;
  let dwell: ReturnType<typeof setTimeout> | undefined;
  let leaving: ReturnType<typeof setTimeout> | undefined;

  const clear = () => {
    clearTimeout(dwell);
    clearTimeout(leaving);
    dwell = leaving = undefined;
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
    move(dx, dy) {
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
    },
    release(moved) {
      dragging = false;
      if (moved) set(false);
      else toggle();
    },
    activate: toggle,
    fold: () => set(false),
    dispose: clear,
  };
}
