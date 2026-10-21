/** Quality tiers: chosen from the GPU, then adapted from measured frame times (spec §3). */
export type Tier = 'low' | 'high';
export type Quality = { dpr: number; bloom: 'full' | 'half' | 'off'; dof: boolean; msaa: 0 | 4; budgetScale: number };

// shortcut: tier regex and thresholds tuned on the owner bench (Task 12).
const INTEGRATED = /Intel|AMD Radeon( Pro)? Vega|Iris|UHD|HD Graphics|SwiftShader|llvmpipe/i;
const SLOW_MS = 22;
const FAST_MS = 12;
const WINDOW_MS = 2_000;
/** A longer gap between rendered frames means the scene rested: the window starts over. */
const GAP_MS = 250;
const BUDGET_STEP = 0.6;
const BUDGET_FLOOR = 0.3;
const BLOOM_DOWN = { full: 'half', half: 'off', off: 'off' } as const;
const BLOOM_UP = { off: 'half', half: 'full', full: 'full' } as const;
const BLOOM_RANK = { off: 0, half: 1, full: 2 } as const;

const dprOf = () => Math.min(2, globalThis.devicePixelRatio || 1);

export function chooseTier(gpu: { renderer: string; maxTextureSize: number }): Tier {
  return INTEGRATED.test(gpu.renderer) || gpu.maxTextureSize < 8192 ? 'low' : 'high';
}

/** The tier's starting point (and ceiling). `dof` is used only while a node is focused. */
export function initialQuality(tier: Tier, devicePixelRatio = dprOf()): Quality {
  return tier === 'low'
    ? { dpr: 1, bloom: 'half', dof: false, msaa: 0, budgetScale: 1 }
    : { dpr: Math.min(2, devicePixelRatio), bloom: 'full', dof: true, msaa: 4, budgetScale: 1 };
}

/**
 * One notch per measured window: above 22 ms (p90) down — dof, bloom half, bloom off, dpr 1, node budget × 0.6
 * (floor 0.3); below 12 ms up in the reverse order, never past `ceiling` (the tier's initial quality).
 */
export function adapt(q: Quality, frameMsP90: number, ceiling: Quality = initialQuality('high')): Quality {
  if (frameMsP90 > SLOW_MS) {
    if (q.dof) return { ...q, dof: false };
    if (q.bloom !== 'off') return { ...q, bloom: BLOOM_DOWN[q.bloom] };
    if (q.dpr > 1) return { ...q, dpr: 1 };
    if (q.budgetScale > BUDGET_FLOOR) return { ...q, budgetScale: Math.max(BUDGET_FLOOR, q.budgetScale * BUDGET_STEP) };
    return q;
  }
  if (frameMsP90 < FAST_MS) {
    if (q.budgetScale < ceiling.budgetScale) return { ...q, budgetScale: Math.min(ceiling.budgetScale, q.budgetScale / BUDGET_STEP) };
    if (q.dpr < ceiling.dpr) return { ...q, dpr: ceiling.dpr };
    if (BLOOM_RANK[q.bloom] < BLOOM_RANK[ceiling.bloom]) return { ...q, bloom: BLOOM_UP[q.bloom] };
    if (!q.dof && ceiling.dof) return { ...q, dof: true };
  }
  return q;
}

/** Times rendered frames; every 2 s of continuous rendering yields their p90 (a pause starts a new window). */
export class FrameWindow {
  private start = -Infinity;
  private last = -Infinity;
  private ms: number[] = [];

  /** Call once per rendered frame with `performance.now()`; returns `{ p90 }` when a window is complete. */
  push(now: number): { p90: number } | null {
    const dt = now - this.last;
    this.last = now;
    if (dt > GAP_MS) {
      this.start = now;
      this.ms = [];
      return null;
    }
    this.ms.push(dt);
    if (now - this.start < WINDOW_MS) return null;
    const sorted = this.ms.sort((a, b) => a - b);
    const p90 = sorted[Math.min(sorted.length - 1, Math.floor(0.9 * sorted.length))]!;
    this.start = now;
    this.ms = [];
    return { p90 };
  }
}
