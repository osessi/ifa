import { describe, expect, it } from 'vitest';
import { LABEL_BUDGET, labelText, nearestSlot, pickLabels, projectSlots } from './labels';

/** `n` slots in a grid 100 px apart (no overlap), depth 0.5. */
function grid(n: number): Float32Array {
  const p = new Float32Array(3 * n);
  for (let i = 0; i < n; i++) {
    p[3 * i] = 100 * (i % 20);
    p[3 * i + 1] = 40 * Math.floor(i / 20);
    p[3 * i + 2] = 0.5;
  }
  return p;
}

describe('pickLabels', () => {
  it('pick_labels_priority_and_budget', () => {
    const n = 200;
    const projected = grid(n);
    const importance = Float32Array.from({ length: n }, (_, i) => i / n);
    const text = (s: number) => `label ${s}`;
    const out = pickLabels({ visible: (s) => s !== 199, projected, importance, hovered: 3, focused: [10, 11], neighbours: Int32Array.from([5, 6]), near: [7], text, budget: LABEL_BUDGET });
    expect(out.slice(0, 7)).toEqual([3, 10, 11, 6, 5, 7, 198]);
    expect(out.length).toBe(48);
    expect(out).not.toContain(199);
    expect(new Set(out).size).toBe(out.length);

    // Overlapping boxes: slot 1 sits on top of slot 0 and is dropped.
    const p = grid(3);
    p[3] = 5;
    p[4] = 4;
    const o = pickLabels({ visible: () => true, projected: p, importance: Float32Array.from([1, 0.9, 0.1]), hovered: null, focused: [], neighbours: new Int32Array(), near: [], text: () => 'Awa', budget: 48 });
    expect(o).toEqual([0, 2]);
    // Behind the camera (depth outside [0, 1]) is never labelled.
    p[5] = 1.5;
    expect(pickLabels({ visible: () => true, projected: p, importance: Float32Array.from([0, 1, 0.1]), hovered: 2, focused: [], neighbours: new Int32Array(), near: [], text: () => 'x', budget: 48 })).toEqual([2, 0]);
  });
});

describe('screen space', () => {
  // Orthographic-like matrix: x, y map 1:1 to clip space, z → depth 0.5.
  const m = [0.1, 0, 0, 0, 0, 0.1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];

  it('project_and_pick_nearest', () => {
    const pos = Float32Array.from([0, 0, 0, 5, 5, 0, -9, 0, 0]);
    const out = new Float32Array(9);
    projectSlots(m, pos, 3, 200, 100, out);
    expect([...out.slice(0, 3)]).toEqual([100, 50, 0.5]);
    expect([...out.slice(3, 5)]).toEqual([150, 25]);
    // Within 12 px only, visible only, nearest first.
    expect(nearestSlot(out, 3, () => true, 104, 52, 12)).toBe(0);
    expect(nearestSlot(out, 3, () => true, 130, 40, 12)).toBeNull();
    expect(nearestSlot(out, 3, (s) => s !== 0, 104, 52, 12)).toBeNull();
    // A point behind the camera (w ≤ 0) never projects on screen.
    const behind = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -1, 0, 0, 0, 0];
    projectSlots(behind, Float32Array.from([0, 0, 2]), 1, 200, 100, out);
    expect(out[2]).toBe(-1);
  });
});

describe('labelText', () => {
  const base = { importance: 0.5, pinned: false, localOnly: false, firstAt: 0, lastAt: 0 };
  it('label_text_for_beads_and_items', () => {
    expect(labelText({ ...base, id: 'summary:d1', kind: 'summary', subkind: 'day', label: '2026-10-13' }, 2026)).toBe('mardi 13');
    expect(labelText({ ...base, id: 'summary:w1', kind: 'summary', subkind: 'week', label: '2026-10-12' }, 2026, '2026-10')).toBe('semaine du 12');
    expect(labelText({ ...base, id: 'summary:w2', kind: 'summary', subkind: 'week', label: '2026-03-09' }, 2026, '2026-10')).toBe('semaine du 9 mars');
    expect(labelText({ id: 'month:2026-10', kind: 'month', label: '2026-10', firstAt: 0, lastAt: 0, weeks: [], synthetic: true }, 2026)).toBe('octobre');
    expect(labelText({ id: 'month:2025-10', kind: 'month', label: '2025-10', firstAt: 0, lastAt: 0, weeks: [], synthetic: true }, 2026)).toBe('octobre 2025');
    expect(labelText({ ...base, id: 'entity:a', kind: 'entity', subkind: 'person', label: 'Awa‮ evil' }, 2026)).toBe('Awa evil');
    expect(labelText({ ...base, id: 'episode:a', kind: 'episode', subkind: 'conversation', label: 'x'.repeat(100) }, 2026)).toHaveLength(49);
  });
});
