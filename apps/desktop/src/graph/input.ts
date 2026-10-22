import type { NavAction, NavState } from './nav';

/** Days of time cursor per pixel of two-finger scroll. */
// shortcut: a linear scale (old rings scrub slowly); tune on the owner bench (Task 12), the timeline covers long jumps.
export const SCRUB_PER_PX = 0.04;

/** Camera-only gestures (the nav state does not change). */
export type CameraAction = { type: 'dolly'; delta: number } | { type: 'pan'; dx: number; dy: number };

type KeyInput = { key: string; metaKey: boolean; shiftKey: boolean; altKey: boolean; target?: EventTarget | null };
type Target = { tagName?: string; isContentEditable?: boolean; dataset?: Record<string, string | undefined> } | null | undefined;

const isTextField = (t: Target) => !!t && (t.isContentEditable === true || ['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName ?? ''));
const isControl = (t: Target) => !!t && ['BUTTON', 'A', 'SUMMARY'].includes(t.tagName ?? '');
/** The scene itself has the keyboard (the stage element, or nothing focused). */
const onStage = (t: Target) => !t || t.tagName === undefined || t.tagName === 'BODY' || t.dataset?.graphStage !== undefined;

/**
 * The graph's keyboard map; null leaves the key to the page (text fields, focused buttons, system shortcuts).
 * `F6` moves the keyboard between the scene and the HUD ('hud'). Tab cycles the moments of a focused day or node
 * only while the scene has the keyboard; otherwise it moves through the HUD as usual.
 */
export function keyToAction(e: KeyInput, s: NavState): NavAction | 'search' | 'hud' | null {
  const t = e.target as Target;
  if (e.key === 'F6') return 'hud';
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
    case 'Tab': {
      const level = s.stack[s.stack.length - 1]!.level;
      return onStage(t) && (level === 'day' || level === 'node') ? { type: 'cycle', dir: e.shiftKey ? -1 : 1 } : null;
    }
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
