import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CROSS_LAYOUT, CROWN_KEEP_PX, DRAG_STUCK_MS, DWELL_MS, FOLD_MS, ORB_HIT_PX, ORB_RADIUS_PX, createCrown, onShape } from './crownLogic';

let changes: boolean[];
const make = () => createCrown((open) => changes.push(open));

beforeEach(() => {
  vi.useFakeTimers();
  changes = [];
});
afterEach(() => vi.useRealTimers());

describe('orb crown', () => {
  it('near_but_outside_the_orb_never_opens', () => {
    const c = make();
    // Just past the sphere's few-pixel margin, held long.
    c.move(ORB_HIT_PX + 1, 0);
    vi.advanceTimersByTime(DWELL_MS * 10);
    // In the orb window's corner (its square is 160 px): still not on the orb.
    c.move(70, 70);
    vi.advanceTimersByTime(DWELL_MS * 10);
    expect(c.open).toBe(false);
    expect(changes).toEqual([]);
  });

  it('a_quick_crossing_never_opens', () => {
    const c = make();
    c.move(-ORB_HIT_PX, 0);
    vi.advanceTimersByTime(DWELL_MS / 3);
    c.move(0, 0);
    vi.advanceTimersByTime(DWELL_MS / 3);
    c.move(ORB_HIT_PX + 10, 0);
    vi.advanceTimersByTime(DWELL_MS * 5);
    expect(c.open).toBe(false);
  });

  it('a_dwell_on_the_orb_opens', () => {
    const c = make();
    // On the sphere's edge (within the margin), then resting.
    c.move(ORB_RADIUS_PX + 5, 0);
    vi.advanceTimersByTime(DWELL_MS - 1);
    expect(c.open).toBe(false);
    vi.advanceTimersByTime(1);
    expect(c.open).toBe(true);
    expect(changes).toEqual([true]);
  });

  it('a_click_opens_at_once_and_a_second_click_folds', () => {
    const c = make();
    c.press();
    c.release(false);
    expect(c.open).toBe(true);
    c.press();
    c.release(false);
    expect(c.open).toBe(false);
    expect(changes).toEqual([true, false]);
  });

  it('stays_on_the_way_to_a_button_and_folds_after_leaving', () => {
    const c = make();
    c.move(0, 0);
    vi.advanceTimersByTime(DWELL_MS);
    // Across the corridor to a button, slowly: still open.
    for (const d of [80, 100, 120, 150, CROWN_KEEP_PX]) {
      c.move(d, 0);
      vi.advanceTimersByTime(FOLD_MS * 2);
    }
    expect(c.open).toBe(true);
    // Out of the crown: folds after its grace, unless the pointer comes back in time.
    c.move(CROWN_KEEP_PX + 20, 0);
    vi.advanceTimersByTime(FOLD_MS - 50);
    c.move(100, 0);
    vi.advanceTimersByTime(FOLD_MS * 2);
    expect(c.open).toBe(true);
    c.leave();
    vi.advanceTimersByTime(FOLD_MS);
    expect(c.open).toBe(false);
  });

  it('never_opens_while_dragging_and_folds_after_a_drag', () => {
    const c = make();
    c.press();
    c.move(0, 0);
    vi.advanceTimersByTime(DWELL_MS * 5);
    expect(c.open).toBe(false);
    c.release(true);
    expect(c.open).toBe(false);
    // Hovered open, then dragged: folds.
    c.move(0, 0);
    vi.advanceTimersByTime(DWELL_MS);
    c.press();
    c.release(true);
    expect(c.open).toBe(false);
  });

  it('a_pinned_crown_ignores_the_pointer_until_escape', () => {
    const c = make();
    c.activate();
    c.leave();
    c.move(CROWN_KEEP_PX * 3, 0);
    vi.advanceTimersByTime(FOLD_MS * 5);
    expect(c.open).toBe(true);
    c.fold();
    expect(c.open).toBe(false);
  });

  it('a_lost_release_after_a_drag_never_blocks_the_crown', () => {
    const c = make();
    c.press();
    // The pointer moves with no button down: the drag is over.
    c.move(0, 0, 0);
    vi.advanceTimersByTime(DWELL_MS);
    expect(c.open).toBe(true);
    c.fold();
    c.press();
    vi.advanceTimersByTime(DRAG_STUCK_MS);
    c.move(0, 0);
    vi.advanceTimersByTime(DWELL_MS);
    expect(c.open).toBe(true);
  });

  it('live_shape_is_the_orb_and_the_buttons_only', () => {
    expect(onShape(0, 0, null)).toBe(true);
    // The folded window's corners and the open crown's corridor let clicks through.
    expect(onShape(70, 70, null)).toBe(false);
    expect(onShape(0, -100, null)).toBe(false);
    expect(onShape(0, -100, CROSS_LAYOUT)).toBe(true);
    expect(onShape(0, -130, CROSS_LAYOUT)).toBe(true);
    expect(onShape(58, 110, CROSS_LAYOUT)).toBe(true);
    expect(onShape(75, -75, CROSS_LAYOUT)).toBe(false);
  });
});

