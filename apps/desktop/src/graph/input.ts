import type { NavAction, NavState } from './nav';

/** Days of time cursor per pixel of two-finger scroll. */
// shortcut: a linear scale (old rings scrub slowly); tune on the owner bench (Task 12), the timeline covers long jumps.
export const SCRUB_PER_PX = 0.04;

/** Camera-only gestures (the nav state does not change). */
export type CameraAction = { type: 'dolly'; delta: number } | { type: 'pan'; dx: number; dy: number };

type KeyInput = { key: string; metaKey: boolean; shiftKey: boolean; altKey: boolean; target?: EventTarget | null };
type Target = { tagName?: string; isContentEditable?: boolean } | null | undefined;

const isTextField = (t: Target) => !!t && (t.isContentEditable === true || ['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName ?? ''));
const isControl = (t: Target) => !!t && ['BUTTON', 'A', 'SUMMARY'].includes(t.tagName ?? '');

/** The graph's keyboard map; null leaves the key to the page (text fields, focused buttons, system shortcuts). */
export function keyToAction(e: KeyInput, s: NavState): NavAction | 'search' | null {
  const t = e.target as Target;
  if (isTextField(t)) return null;
  if (e.metaKey) {
    if (e.key === 'f' || e.key === 'F') return 'search';
    if (e.key === '[') return { type: 'back' };
    return null;
  }
  // A focused HUD control keeps its own activation and focus keys.
  if (isControl(t) && (e.key === 'Tab' || e.key === 'Enter' || e.key === ' ')) return null;
  switch (e.key) {
    case 'ArrowLeft':
      return { type: 'step', dir: -1 };
    case 'ArrowRight':
      return { type: 'step', dir: 1 };
    case 'ArrowUp':
      return { type: 'zoomIn' };
    case 'ArrowDown':
      return { type: 'zoomOut' };
    case 'Enter':
      return { type: 'inspect' };
    case 'Escape':
      return s.inspectorOpen ? { type: 'closeInspector' } : { type: 'back' };
    case 'Backspace':
      return { type: 'back' };
    case 'Tab':
      return { type: 'cycle', dir: e.shiftKey ? -1 : 1 };
  }
  if (e.altKey) return null;
  if (e.key === 't' || e.key === 'T') return { type: 'today' };
  if (e.key === 'f' || e.key === 'F') return { type: 'fit' };
  return null;
}

/**
 * Trackpad and wheel: pinch (`ctrlKey`) dollies, ⌥ + scroll pans, a two-finger scroll moves the time cursor
 * (towards today when it goes up). A notched mouse wheel (line mode, or ±120 steps with no sideways delta) dollies.
 */
export function wheelToAction(e: {
  deltaX: number;
  deltaY: number;
  ctrlKey: boolean;
  altKey: boolean;
  deltaMode?: number;
  wheelDeltaY?: number;
}): NavAction | CameraAction {
  if (e.ctrlKey) return { type: 'dolly', delta: e.deltaY };
  if (e.altKey) return { type: 'pan', dx: e.deltaX, dy: e.deltaY };
  const notched = (e.deltaMode ?? 0) !== 0 || (e.deltaX === 0 && !!e.wheelDeltaY && e.wheelDeltaY % 120 === 0);
  if (notched) return { type: 'dolly', delta: e.deltaY };
  return { type: 'scrub', delta: e.deltaY * SCRUB_PER_PX };
}
