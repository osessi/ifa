import { describe, expect, it } from 'vitest';
import { ACCEPTED_MS, GULP_MS, NO_DROP, REFUSED_MS, SUCK_END, dropLook, nextDropPhase, type DropPhase, type DropSignal } from './dropLook';

const run = (signals: DropSignal[], from: DropPhase = 'idle') => signals.reduce(nextDropPhase, from);

describe('file given to the orb', () => {
  it('drop_look_sequence', () => {
    // A file dragged anywhere, over the orb, away and back, let go and taken.
    expect(run(['started'])).toBe('open');
    expect(run(['started', 'hover'])).toBe('hover');
    expect(run(['started', 'hover', 'leave'])).toBe('open');
    expect(run(['started', 'hover', 'accepted'])).toBe('accepted');
    // Released elsewhere: back to rest; a late release does not cut the gulp.
    expect(run(['started', 'ended'])).toBe('idle');
    expect(run(['started', 'hover', 'accepted', 'ended'])).toBe('accepted');
    expect(run(['started', 'hover', 'refused'])).toBe('refused');

    // Open: awake, mouth ajar, eyes on the file (no look of its own), leaning toward it.
    const open = dropLook('open', 1000, false, [1, 0]);
    expect(open.mouth).toBeGreaterThan(0.2);
    expect(open.target?.look).toBeUndefined();
    expect(open.shift[0]).toBeGreaterThan(0);
    // Hover: wider mouth, swollen, leaning further.
    const hover = dropLook('hover', 1000, false, [1, 0]);
    expect(hover.mouth).toBeGreaterThan(open.mouth);
    expect(hover.scale).toBeGreaterThan(open.scale);
    expect(hover.shift[0]).toBeGreaterThan(open.shift[0]);
    // The gulp: mouth wide while the file goes in, a squash, then closed and happy eyes.
    expect(dropLook('accepted', SUCK_END / 2, false).mouth).toBe(1);
    const squashed = [100, 300, 450, 600, 800].map((t) => dropLook('accepted', t, false).squash);
    expect(squashed.some(([sx, sy]) => Math.abs(sx - 1) > 0.03 || Math.abs(sy - 1) > 0.03)).toBe(true);
    const content = dropLook('accepted', GULP_MS + 200, false);
    expect(content.mouth).toBe(0);
    expect(content.happy).toBeGreaterThan(0.9);
    expect(content.active).toBe(true);
    expect(dropLook('accepted', ACCEPTED_MS, false)).toEqual(NO_DROP);
    // Refused: a head shake, then rest.
    expect(Math.abs(dropLook('refused', REFUSED_MS / 4, false).shift[0])).toBeGreaterThan(0);
    expect(dropLook('refused', REFUSED_MS, false)).toEqual(NO_DROP);
    expect(dropLook('idle', 0, false)).toEqual(NO_DROP);
  });

  it('reduced motion: still poses, no lean, no squash, no shake', () => {
    for (const t of [0, 100, 450, 800, 1500]) {
      for (const phase of ['open', 'hover', 'accepted', 'refused'] as const) {
        const d = dropLook(phase, t, true, [1, 1]);
        expect(d.squash, `${phase} ${t}`).toEqual([1, 1]);
        expect(d.shift, `${phase} ${t}`).toEqual([0, 0]);
      }
    }
    expect(dropLook('hover', 0, true).active).toBe(false);
    expect(dropLook('accepted', 100, true).mouth).toBe(0);
    expect(dropLook('accepted', 100, true).happy).toBe(1);
  });
});
