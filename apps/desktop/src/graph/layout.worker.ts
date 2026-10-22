import { forceCollide, forceManyBody, forceSimulation, forceX, forceY, forceZ, type SimNode } from 'd3-force-3d';

/** An entity never ends further than this from its anchor. */
export const MAX_DRIFT = 4;
const MAX_TICKS = 150;
const MIN_ALPHA = 0.02;
const POST_EVERY = 10;

export interface LayoutInput {
  /** xyz per slot: start positions (anchors for a fresh layout). */
  positions: Float32Array;
  anchors: Float32Array;
  /** 1 = entity (moves around its anchor), 0 = pinned at its spiral place. */
  movable: Uint8Array;
  sizes: Float32Array;
}
export type LayoutRun = { type: 'run' } & LayoutInput;
export type LayoutMessage = { type: 'positions' | 'done'; positions: Float32Array };

/**
 * The light local force around entity anchors: a spring to the anchor, collision and a short-range repulsion
 * between entities; everything else stays exactly in place. `onProgress` gets the positions every 10 ticks.
 */
export function simulate(input: LayoutInput, ticks = MAX_TICKS, onProgress?: (p: Float32Array) => void): Float32Array {
  const { positions, anchors, movable, sizes } = input;
  // Only entities take part: the fixed beads would cost most of each tick (Intel: ~60 s for 10 000 nodes) for
  // collisions that hardly happen (entities float 6 to 9 units off the disc).
  const slots: number[] = [];
  for (let i = 0; i < movable.length; i++) if (movable[i]) slots.push(i);
  const nodes: SimNode[] = slots.map((i) => ({ x: positions[3 * i]!, y: positions[3 * i + 1]!, z: positions[3 * i + 2]! }));
  const anchor = (k: number) => (_: SimNode, j: number) => anchors[3 * slots[j]! + k]!;
  const sim = forceSimulation(nodes, 3)
    .stop()
    .force('x', forceX(anchor(0)).strength(0.35))
    .force('y', forceY(anchor(1)).strength(0.35))
    .force('z', forceZ(anchor(2)).strength(0.35))
    .force('collide', forceCollide((_, j) => sizes[slots[j]!]! + 0.6))
    .force('charge', forceManyBody().strength(-4).distanceMax(8));

  const out = positions.slice();
  const write = () => {
    nodes.forEach((d, j) => {
      const i = slots[j]!;
      out[3 * i] = d.x;
      out[3 * i + 1] = d.y;
      out[3 * i + 2] = d.z;
    });
  };
  for (let t = 1; t <= ticks && nodes.length > 0; t++) {
    sim.tick();
    nodes.forEach((d, j) => {
      const i = slots[j]!;
      const dx = d.x - anchors[3 * i]!;
      const dy = d.y - anchors[3 * i + 1]!;
      const dz = d.z - anchors[3 * i + 2]!;
      const len = Math.hypot(dx, dy, dz);
      if (len > MAX_DRIFT) {
        const k = MAX_DRIFT / len;
        d.x = anchors[3 * i]! + dx * k;
        d.y = anchors[3 * i + 1]! + dy * k;
        d.z = anchors[3 * i + 2]! + dz * k;
      }
    });
    if (sim.alpha() < MIN_ALPHA) break;
    if (onProgress && t % POST_EVERY === 0) {
      write();
      onProgress(out.slice());
    }
  }
  write();
  return out;
}

// Worker entry (absent under tests, where this file is imported as a module).
if ('WorkerGlobalScope' in globalThis) {
  self.onmessage = (e: MessageEvent<LayoutRun>) => {
    if (e.data.type !== 'run') return;
    const post = (type: LayoutMessage['type'], positions: Float32Array) =>
      self.postMessage({ type, positions } satisfies LayoutMessage, { transfer: [positions.buffer] });
    post('done', simulate(e.data, MAX_TICKS, (p) => post('positions', p)));
  };
}
