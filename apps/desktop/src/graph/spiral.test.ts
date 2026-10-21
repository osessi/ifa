import { describe, expect, it } from 'vitest';
import { ARC, B, LOD, R0, ageAtPoint, ageOf, ageOfArc, arcOf, dayKeyOf, lodOf, lodVisible, msUntilNextMidnight, spiralPoint } from './spiral';

const PARIS = 'Europe/Paris';
const point = (u: number) => {
  const out = new Float32Array(3);
  spiralPoint(u, out, 0);
  return out;
};
const dist = (a: ArrayLike<number>, b: ArrayLike<number>) => Math.hypot(a[0]! - b[0]!, a[1]! - b[1]!, a[2]! - b[2]!);

describe('spiral of time', () => {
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
  });

  it('today_is_at_centre', () => {
    expect(Math.hypot(...point(arcOf(0)))).toBeCloseTo(R0, 5);
    for (let age = 1; age < 400; age++) expect(Math.hypot(...point(arcOf(age)))).toBeGreaterThan(R0);
  });

  it('arm_spacing_is_even', () => {
    for (let u = 10; u < 500; u += 7) {
      const d = dist(point(u), point(u + 1));
      expect(d).toBeGreaterThan(ARC * 0.85);
      expect(d).toBeLessThan(ARC * 1.15);
    }
    // The next turn along the same direction sits about 2πB further out.
    const p = point(200);
    const angle = Math.atan2(p[2]!, p[0]!);
    let best = Infinity;
    for (let u = 200; u < 400; u += 0.01) {
      const q = point(u);
      const turned = 1 - Math.cos(Math.atan2(q[2]!, q[0]!) - angle);
      if (u > 210 && turned < 2e-6) {
        best = Math.hypot(q[0]!, q[2]!) - Math.hypot(p[0]!, p[2]!);
        break;
      }
    }
    expect(Math.abs(best - 2 * Math.PI * B)).toBeLessThan(0.3);
  });

  it('ten_years_fit_bounded_radius', () => {
    expect(Math.hypot(...point(arcOf(3650)))).toBeLessThan(120);
  });

  it('lod_levels', () => {
    expect(lodOf('episode', 300)).toBe(LOD.DAY);
    expect(lodOf('day', 300)).toBe(LOD.DAY);
    expect(lodOf('week', 3)).toBe(LOD.WEEK);
    expect(lodOf('entity', 28)).toBe(LOD.DAY);
    expect(lodOf('entity', 29)).toBe(LOD.WEEK);
    expect(lodOf('month', 400)).toBe(LOD.MONTH);
  });

  it('lod_visibility', () => {
    expect(lodVisible(LOD.DAY, 200, 40)).toBe(false);
    expect(lodVisible(LOD.DAY, 200, 20)).toBe(true);
    expect(lodVisible(LOD.DAY, 10, 100)).toBe(true);
    expect(lodVisible(LOD.MONTH, 200, 80)).toBe(true);
    expect(lodVisible(LOD.MONTH, 200, 40)).toBe(false);
    expect(lodVisible(LOD.MONTH, 100, 80)).toBe(false);
    expect(lodVisible(LOD.WEEK, 200, 80)).toBe(false);
    expect(lodVisible(LOD.WEEK, 200, 40)).toBe(true);
    expect(lodVisible(LOD.WEEK, 100, 80)).toBe(true);
  });

  it('point_back_to_age', () => {
    for (const age of [0, 3.5, 28, 100, 182, 900, 3650]) expect(ageOfArc(arcOf(age))).toBeCloseTo(age, 6);
    // A click on the arm (or a little off it) gives back that bead's age; a click in the hole gives today.
    for (const age of [0, 2, 7, 40, 300]) {
      const p = point(arcOf(age));
      expect(ageAtPoint(p[0]!, p[2]!)).toBeCloseTo(age, 3);
      expect(ageAtPoint(p[0]! * 1.03, p[2]! * 1.03)).toBeCloseTo(age, 0);
    }
    expect(ageAtPoint(0.1, 0.1)).toBe(0);
  });
});
