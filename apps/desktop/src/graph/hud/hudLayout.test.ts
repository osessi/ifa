import { describe, expect, it } from 'vitest';
import { TITLE_BAR, intersects, layoutHud, type Rect } from './hudLayout';

const KEEPOUT = { width: 300, height: 260 };

/** Keep-outs at the four corners and the middle of the right edge. */
function keepouts(w: number, h: number): Record<string, Rect> {
  const { width, height } = KEEPOUT;
  return {
    topLeft: { x: 0, y: 0, width, height },
    topRight: { x: w - width, y: 0, width, height },
    bottomLeft: { x: 0, y: h - height, width, height },
    bottomRight: { x: w - width, y: h - height, width, height },
    middleRight: { x: w - width, y: (h - height) / 2, width, height },
    // Orb, bubble and alerts together at the right edge.
    orbBubbleAlerts: { x: w - 360, y: Math.max(0, (h - 700) / 2), width: 360, height: Math.min(700, h) },
  };
}

describe('layoutHud', () => {
  for (const [w, h] of [
    [1440, 900],
    [1024, 640],
  ] as const) {
    it(`hud_avoids_keepout ${w}x${h}`, () => {
      for (const [where, k] of Object.entries(keepouts(w, h))) {
        const hud = layoutHud({ w, h }, k);
        for (const [name, r] of Object.entries(hud)) {
          expect(intersects(r, k), `${where}: ${name}`).toBe(false);
          // Never under the traffic lights or the drag strip.
          expect(r.width === 0 || r.y >= TITLE_BAR, `${where}: ${name} below the title bar`).toBe(true);
          expect(r.x >= 0 && r.y >= 0 && r.x + r.width <= w && r.y + r.height <= h, `${where}: ${name} on screen`).toBe(true);
        }
        // The inspector sits on the side opposite the keep-out.
        const left = k.x + k.width / 2 < w / 2;
        expect(hud.inspector.x > w / 2, `${where}: inspector side`).toBe(left);
        expect(hud.inspector.width).toBe(340);
        expect(hud.timeline.height).toBe(64);
        // The overview (no inspector) keeps out of it too.
        for (const [name, r] of Object.entries(layoutHud({ w, h }, k, false))) expect(intersects(r, k), `${where}: overview ${name}`).toBe(false);
      }
    });
  }

  it('hud_without_keepout_defaults', () => {
    const hud = layoutHud({ w: 1440, h: 900 }, null);
    expect(hud.inspector).toEqual({ x: 1440 - 16 - 340, y: TITLE_BAR, width: 340, height: 900 - TITLE_BAR - 16 });
    expect(hud.timeline).toEqual({ x: 16, y: 900 - 16 - 64, width: 1440 - 16 - 340 - 16 - 16, height: 64 });
    // The view toggle closes the breadcrumb's row, at the other end.
    expect(hud.toggle.y).toBe(TITLE_BAR);
    expect(hud.toggle.x + hud.toggle.width).toBe(1440 - 16 - 340 - 16);
    expect(intersects(hud.toggle, hud.breadcrumb)).toBe(false);
    // The overview has no inspector: its timeline spans the window.
    expect(layoutHud({ w: 1440, h: 900 }, null, false).timeline.width).toBe(1440 - 32);
    expect(hud.breadcrumb.x).toBe(16);
    expect(hud.breadcrumb.y).toBe(TITLE_BAR);
    expect(intersects(hud.breadcrumb, { x: 0, y: 0, width: 80, height: TITLE_BAR })).toBe(false);
    expect(hud.search.x).toBe(16);
    expect(hud.search.y).toBeGreaterThan(hud.breadcrumb.y);
    // Narrow windows: the inspector overlays the scene, the bars use the whole width.
    const narrow = layoutHud({ w: 800, h: 600 }, null);
    expect(narrow.timeline.width).toBe(800 - 32);
    expect(narrow.inspector.x).toBe(800 - 16 - 340);
  });
});
