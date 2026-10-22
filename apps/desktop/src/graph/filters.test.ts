import { describe, expect, it } from 'vitest';
import { BASE_DAY_MS, TYPE_INDEX, isVisible, toDay, typeMask } from './filters';

describe('filters', () => {
  it('is_visible_by_type_and_range', () => {
    const mask = typeMask(['person', 'day']);
    const person = { typeIndex: TYPE_INDEX.person!, firstDay: 10, lastDay: 20 };
    const topic = { typeIndex: TYPE_INDEX.topic!, firstDay: 10, lastDay: 20 };
    expect(isVisible(person, { mask, from: 15, to: 30 })).toBe(true);
    expect(isVisible(person, { mask, from: 20, to: 30 })).toBe(true);
    expect(isVisible(person, { mask, from: 21, to: 30 })).toBe(false);
    expect(isVisible(person, { mask, from: 0, to: 9 })).toBe(false);
    expect(isVisible(topic, { mask, from: 15, to: 30 })).toBe(false);
  });

  it('type_indices_fit_a_mask', () => {
    const all = Object.values(TYPE_INDEX);
    expect(new Set(all).size).toBe(all.length);
    expect(Math.max(...all)).toBeLessThanOrEqual(31);
    for (const k of ['person', 'other', 'conversation', 'recap', 'day', 'week', 'month']) expect(TYPE_INDEX[k]).toBeDefined();
  });

  it('day_encoding_precision', () => {
    expect(toDay(BASE_DAY_MS)).toBe(0);
    const t = Date.UTC(2031, 5, 1, 12, 0);
    const days = new Float32Array([toDay(t), toDay(t + 60_000)]);
    expect(days[1]).toBeGreaterThan(days[0]!);
  });
});
