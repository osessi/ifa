import { describe, expect, it } from 'vitest';
import { ageOf, ageOfArc, arcOf, dayKeyOf, msUntilNextMidnight } from './days';

const PARIS = 'Europe/Paris';

describe('local days', () => {
  it('ages_follow_local_midnight_and_dst', () => {
    expect(ageOf('2026-10-19', '2026-10-21')).toBe(2);
    expect(ageOf('2026-10-24', '2026-10-26')).toBe(2);
    expect(ageOf('2025-12-31', '2026-01-01')).toBe(1);
    // 23:30 local (UTC+2) on 2026-10-24.
    const lateEvening = Date.UTC(2026, 9, 24, 21, 30);
    expect(dayKeyOf(lateEvening, PARIS)).toBe('2026-10-24');
    expect(dayKeyOf(lateEvening + 31 * 60_000, PARIS)).toBe('2026-10-25');
    expect(Math.abs(msUntilNextMidnight(lateEvening, PARIS) - 30 * 60_000)).toBeLessThanOrEqual(1000);
    // 00:30 local on 2026-10-25, a 25-hour day.
    const afterMidnight = Date.UTC(2026, 9, 24, 22, 30);
    expect(Math.abs(msUntilNextMidnight(afterMidnight, PARIS) - (24 * 60 + 30) * 60_000)).toBeLessThanOrEqual(1000);
    expect(msUntilNextMidnight(Date.UTC(2026, 9, 21, 12), 'UTC')).toBe(12 * 3_600_000);
  });

  it('arc_compresses_with_age', () => {
    expect(arcOf(0)).toBe(0);
    expect(arcOf(28)).toBe(28);
    expect(arcOf(31)).toBe(29);
    expect(arcOf(192) - arcOf(182)).toBeCloseTo(1, 10);
    expect(arcOf(182)).toBeCloseTo(28 + 154 / 3, 10);
    for (let a = 0; a < 4000; a += 0.5) expect(arcOf(a + 0.5)).toBeGreaterThan(arcOf(a));
    for (const a of [0, 3, 28, 100, 182, 900]) expect(ageOfArc(arcOf(a))).toBeCloseTo(a, 8);
  });
});
