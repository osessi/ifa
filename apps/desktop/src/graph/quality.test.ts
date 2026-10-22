import { describe, expect, it } from 'vitest';
import { FRAMES_PER_VERDICT, FrameWindow, adapt, chooseTier, initialQuality } from './quality';

describe('quality', () => {
  it('choose_tier_intel_is_low', () => {
    expect(chooseTier({ renderer: 'ANGLE (Intel, Intel(R) Iris(TM) Plus Graphics, OpenGL 4.1)', maxTextureSize: 16384 })).toBe('low');
    expect(chooseTier({ renderer: 'ANGLE (AMD, AMD Radeon Pro Vega 20, OpenGL 4.1)', maxTextureSize: 16384 })).toBe('low');
    expect(chooseTier({ renderer: 'Apple M2', maxTextureSize: 16384 })).toBe('high');
    expect(chooseTier({ renderer: 'Apple M2', maxTextureSize: 4096 })).toBe('low');
  });

  it('choose_tier_masked_gpu_uses_cpu_arch', () => {
    // WebKit hides the GPU name: the core's CPU architecture decides (Intel Macs have integrated or older GPUs).
    for (const renderer of ['Apple GPU', 'WebKit WebGL', '']) {
      expect(chooseTier({ renderer, maxTextureSize: 16384, cpuArch: 'x86_64' })).toBe('low');
      expect(chooseTier({ renderer, maxTextureSize: 16384, cpuArch: 'aarch64' })).toBe('high');
      // Unknown: the safe side.
      expect(chooseTier({ renderer, maxTextureSize: 16384 })).toBe('low');
    }
    // A real name wins over the architecture.
    expect(chooseTier({ renderer: 'Apple M2', maxTextureSize: 16384, cpuArch: 'x86_64' })).toBe('high');
  });

  it('adapt_steps_down_in_order', () => {
    let q = initialQuality('high', 2);
    expect(q).toEqual({ dpr: 2, bloom: 'full', dof: true, msaa: 4, budgetScale: 1 });
    const seen = [];
    for (let i = 0; i < 5; i++) {
      q = adapt(q, 30);
      seen.push({ ...q });
    }
    expect(seen.map((x) => [x.dof, x.bloom, x.dpr, x.budgetScale])).toEqual([
      [false, 'full', 2, 1],
      [false, 'half', 2, 1],
      [false, 'off', 2, 1],
      [false, 'off', 1, 1],
      [false, 'off', 1, 0.6],
    ]);
    q = adapt(q, 30);
    expect(q.budgetScale).toBeCloseTo(0.36);
    for (let i = 0; i < 5; i++) q = adapt(q, 30);
    expect(q.budgetScale).toBe(0.3);
    expect(initialQuality('low', 2)).toEqual({ dpr: 1, bloom: 'half', dof: false, msaa: 0, budgetScale: 1 });
  });

  it('adapt_steps_up_when_fast', () => {
    const low = { dpr: 1, bloom: 'off', dof: false, msaa: 4, budgetScale: 0.36 } as const;
    // Up, one notch at a time, in the reverse order, never past the tier's ceiling.
    const ceiling = initialQuality('high', 2);
    let q = adapt(low, 8, ceiling);
    expect(q.budgetScale).toBeCloseTo(0.6);
    q = adapt(adapt(q, 8, ceiling), 8, ceiling);
    expect([q.budgetScale, q.dpr]).toEqual([1, 2]);
    q = adapt(adapt(adapt(q, 8, ceiling), 8, ceiling), 8, ceiling);
    expect(q).toEqual(ceiling);
    expect(adapt(ceiling, 8, ceiling)).toBe(ceiling);
    // Between the thresholds nothing changes.
    expect(adapt(low, 16, ceiling)).toBe(low);
  });

  it('frame_window_measures_rendered_frames', () => {
    const w = new FrameWindow();
    let t = 0;
    let verdict = null;
    let pushes = 0;
    // On-demand bursts (a 450 ms flight, then rest): rendered frames add up across the pauses.
    for (let burst = 0; burst < 10 && !verdict; burst++) {
      t += 5_000;
      w.push(t); // the first frame after a rest only starts the timing
      for (let i = 0; i < 27 && !verdict; i++, pushes++) verdict = w.push((t += 30));
    }
    expect(verdict).toEqual({ p90: 30 });
    expect(pushes).toBe(FRAMES_PER_VERDICT);
    // The pauses never count as slow frames.
    for (let i = 0; i < FRAMES_PER_VERDICT * 2 && !(verdict = w.push((t += i % 30 === 0 ? 3_000 : 10))); i++);
    expect(verdict).toEqual({ p90: 10 });
  });
});
