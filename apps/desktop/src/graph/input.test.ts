import { describe, expect, it } from 'vitest';
import { SCRUB_PER_PX, keyToAction, wheelToAction } from './input';
import { initialNav } from './nav';

const key = (k: string, o: { metaKey?: boolean; shiftKey?: boolean; altKey?: boolean; target?: unknown } = {}) =>
  ({ key: k, metaKey: false, shiftKey: false, altKey: false, ...o }) as Parameters<typeof keyToAction>[0];

describe('keyToAction', () => {
  const s = initialNav();
  const open = { ...s, inspectorOpen: true };

  it('keys_map_to_actions', () => {
    expect(keyToAction(key('ArrowLeft'), s)).toEqual({ type: 'step', dir: -1 });
    expect(keyToAction(key('ArrowRight'), s)).toEqual({ type: 'step', dir: 1 });
    expect(keyToAction(key('ArrowUp'), s)).toEqual({ type: 'zoomIn' });
    expect(keyToAction(key('ArrowDown'), s)).toEqual({ type: 'zoomOut' });
    expect(keyToAction(key('Enter'), s)).toEqual({ type: 'inspect' });
    expect(keyToAction(key('Escape'), open)).toEqual({ type: 'closeInspector' });
    expect(keyToAction(key('Escape'), s)).toEqual({ type: 'back' });
    expect(keyToAction(key('[', { metaKey: true }), s)).toEqual({ type: 'back' });
    expect(keyToAction(key('Backspace'), s)).toEqual({ type: 'back' });
    expect(keyToAction(key('f', { metaKey: true }), s)).toBe('search');
    expect(keyToAction(key('t'), s)).toEqual({ type: 'today' });
    expect(keyToAction(key('T', { shiftKey: true }), s)).toEqual({ type: 'today' });
    expect(keyToAction(key('f'), s)).toEqual({ type: 'fit' });
    const day = { ...s, stack: [...s.stack, { level: 'day' as const, id: '2026-10-13' }] };
    expect(keyToAction(key('Tab'), day)).toEqual({ type: 'cycle', dir: 1 });
    expect(keyToAction(key('Tab', { shiftKey: true }), day)).toEqual({ type: 'cycle', dir: -1 });
    expect(keyToAction(key('Tab', { target: { tagName: 'DIV', dataset: { graphStage: '' } } }), day)).toEqual({ type: 'cycle', dir: 1 });
    // Other shortcuts stay the system's (⌘W, ⌘Q…).
    expect(keyToAction(key('w', { metaKey: true }), s)).toBeNull();
    expect(keyToAction(key('x'), s)).toBeNull();
  });

  it('tab_reaches_the_hud', () => {
    // Nothing to cycle at the overview: Tab moves into the HUD.
    expect(keyToAction(key('Tab'), s)).toBeNull();
    // From a HUD control (or any element outside the stage), Tab stays the page's, even with a day focused.
    const day = { ...s, stack: [...s.stack, { level: 'day' as const, id: '2026-10-13' }] };
    expect(keyToAction(key('Tab', { target: { tagName: 'DIV', dataset: {} } }), day)).toBeNull();
    // F6 always switches between the scene and the HUD, from a text field too.
    expect(keyToAction(key('F6'), day)).toBe('hud');
    expect(keyToAction(key('F6', { target: { tagName: 'INPUT' } }), s)).toBe('hud');
  });

  it('keys_ignored_in_text_field', () => {
    for (const tagName of ['INPUT', 'TEXTAREA', 'SELECT']) {
      expect(keyToAction(key('ArrowLeft', { target: { tagName } }), s)).toBeNull();
      expect(keyToAction(key('f', { metaKey: true, target: { tagName } }), s)).toBeNull();
    }
    expect(keyToAction(key('t', { target: { tagName: 'DIV', isContentEditable: true } }), s)).toBeNull();
    // A focused HUD button keeps Tab, Enter and Space for itself; the arrows still navigate.
    expect(keyToAction(key('Tab', { target: { tagName: 'BUTTON' } }), s)).toBeNull();
    expect(keyToAction(key('Enter', { target: { tagName: 'BUTTON' } }), s)).toBeNull();
    expect(keyToAction(key('ArrowRight', { target: { tagName: 'BUTTON' } }), s)).toEqual({ type: 'step', dir: 1 });
  });
});

describe('wheelToAction', () => {
  it('pinch_is_dolly_scroll_is_scrub', () => {
    expect(wheelToAction({ deltaX: 0, deltaY: 8, ctrlKey: true, altKey: false })).toEqual({ type: 'dolly', delta: 8 });
    expect(wheelToAction({ deltaX: 0, deltaY: 50, ctrlKey: false, altKey: false })).toEqual({ type: 'scrub', delta: 50 * SCRUB_PER_PX });
    expect(wheelToAction({ deltaX: 0, deltaY: -50, ctrlKey: false, altKey: false })).toEqual({ type: 'scrub', delta: -50 * SCRUB_PER_PX });
    expect(wheelToAction({ deltaX: 3, deltaY: 4, ctrlKey: false, altKey: true })).toEqual({ type: 'pan', dx: 3, dy: 4 });
    // A notched mouse wheel dollies instead of scrubbing.
    expect(wheelToAction({ deltaX: 0, deltaY: 3, ctrlKey: false, altKey: false, deltaMode: 1 })).toEqual({ type: 'dolly', delta: 3 });
    expect(wheelToAction({ deltaX: 0, deltaY: 100, ctrlKey: false, altKey: false, wheelDeltaY: -120 })).toEqual({ type: 'dolly', delta: 100 });
  });
});
