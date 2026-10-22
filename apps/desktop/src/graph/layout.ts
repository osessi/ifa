import type { LayoutInput, LayoutMessage } from './layout.worker';
import { ageOf, arcOf, dayKeyOf, lodOf, spiralPoint } from './spiral';
import type { GraphStore, StoreNode } from './store';

/** Week beads hang this far below their days; month clusters this far below their weeks. */
export const WEEK_DROP = 2.2;
export const MONTH_DROP = 3.5;
/** Entity kinds floating above the disc; every other kind sits below it. */
const ABOVE = new Set(['person', 'organization']);
const DAY_MS = 86_400_000;
const DATE = /^\d{4}-\d{2}-\d{2}$/;

/** FNV-1a of `salt` and `id`, in [0, 1): a stable per-node jitter. */
export function hash01(id: string, salt: string): number {
  let h = 0x811c9dc5;
  const s = `${salt}\u0000${id}`;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 0x01000193);
  return (h >>> 0) / 4_294_967_296;
}

const addDays = (key: string, n: number) => new Date(Date.parse(`${key}T00:00:00Z`) + n * DAY_MS).toISOString().slice(0, 10);

/**
 * Places every loaded node on the spiral of time for `today` (a local `YYYY-MM-DD` in `timeZone`): positions are a
 * pure function of age and id. Entities get their anchor (the worker then relaxes them around it) and their level
 * of detail. Midnight is a re-run with the new `today`.
 */
export function placeAll(store: GraphStore, today: string, timeZone: string, out: Float32Array): void {
  const p = new Float32Array(3);
  const onArm = (key: string): [number, number, number] => {
    spiralPoint(arcOf(Math.max(0, ageOf(key, today))), p, 0);
    return [p[0]!, p[1]!, p[2]!];
  };
  const dayOf = (ms: number) => dayKeyOf(ms, timeZone);
  const set = (slot: number, x: number, y: number, z: number) => {
    out[3 * slot] = x;
    out[3 * slot + 1] = y;
    out[3 * slot + 2] = z;
  };
  const weekAt = (monday: string): [number, number, number] => {
    let x = 0;
    let z = 0;
    for (let k = 0; k < 7; k++) {
      const [px, , pz] = onArm(addDays(monday, k));
      x += px;
      z += pz;
    }
    return [x / 7, -WEEK_DROP, z / 7];
  };
  const keyOfSummary = (n: { label: string; firstAt: number }) => (DATE.test(n.label) ? n.label : dayOf(n.firstAt));

  const entities: number[] = [];
  for (const s of store.live()) {
    const n = store.node(s);
    if (n.kind === 'month') {
      const weeks = n.weeks.map((id) => store.slotOf(id)).filter((w) => w !== undefined).map((w) => weekAt(keyOfSummary(store.node(w))));
      const mean = (k: 0 | 2) => weeks.reduce((t, w) => t + w[k], 0) / Math.max(1, weeks.length);
      set(s, mean(0), -WEEK_DROP - MONTH_DROP, mean(2));
    } else if (n.kind === 'summary') {
      const key = keyOfSummary(n);
      if (n.subkind === 'week') set(s, ...weekAt(key));
      else set(s, ...onArm(key));
    } else if (n.kind === 'episode') {
      const [cx, cy, cz] = onArm(dayOf(n.firstAt));
      let dx = 2 * hash01(n.id, 'x') - 1;
      let dy = 2 * hash01(n.id, 'y') - 1;
      let dz = 2 * hash01(n.id, 'z') - 1;
      const len = Math.hypot(dx, dy, dz);
      [dx, dy, dz] = len > 1e-6 ? [dx / len, dy / len, dz / len] : [1, 0, 0];
      const k = 1 + 0.3 * hash01(n.id, 'r');
      set(s, cx + 1.6 * dx * k, cy + 1.1 * dy * k, cz + 1.6 * dz * k);
    } else {
      entities.push(s);
    }
  }

  for (const s of entities) {
    const n = store.node(s);
    if (n.kind !== 'entity') continue;
    // Days of the episodes mentioning it, sorted so the mean is identical whatever the load order.
    const days: string[] = [];
    for (const m of store.neighbours(s)) {
      const e = store.node(m);
      if (e.kind === 'episode') days.push(dayOf(e.firstAt));
    }
    days.sort();
    let cx = 0;
    let cz = 0;
    for (const d of days.length > 0 ? days : [today]) {
      const [x, , z] = onArm(d);
      cx += x;
      cz += z;
    }
    cx /= Math.max(1, days.length);
    cz /= Math.max(1, days.length);
    const side = ABOVE.has(n.subkind) ? 1 : -1;
    set(s, 0.7 * cx + 3 * (hash01(n.id, 'a') - 0.5), side * (6 + 3 * hash01(n.id, 'h')), 0.7 * cz + 3 * (hash01(n.id, 'b') - 0.5));
    store.buffers.lod[s] = lodOf('entity', ageOf(dayOf(n.lastAt), today));
  }
}

/**
 * Where the neighbours of a focused entity fan out: a ring around `center` in the plane normal to the camera's `up`,
 * closer for heavier links (radius 3 to 7), written at each neighbour's slot of `out`.
 */
export function bloomOffsets(
  center: [number, number, number],
  neighbours: { slot: number; weight: number }[],
  out: Float32Array,
  up: [number, number, number] = [0, 1, 0],
): void {
  if (neighbours.length === 0) return;
  const max = Math.max(...neighbours.map((n) => n.weight)) || 1;
  // Two unit vectors spanning the plane normal to `up`.
  const [ux, uy, uz] = normalize(up);
  let a = normalize(Math.abs(ux) < 0.9 ? cross([ux, uy, uz], [1, 0, 0]) : cross([ux, uy, uz], [0, 0, 1]));
  const b = cross([ux, uy, uz], a);
  a = normalize(a);
  const order = [...neighbours].sort((p, q) => hash01(String(p.slot), 'bloom') - hash01(String(q.slot), 'bloom'));
  order.forEach((n, i) => {
    const angle = (2 * Math.PI * i) / order.length;
    const r = 3 + 4 * (1 - n.weight / max);
    const c = Math.cos(angle) * r;
    const s = Math.sin(angle) * r;
    out[3 * n.slot] = center[0] + a[0] * c + b[0] * s;
    out[3 * n.slot + 1] = center[1] + a[1] * c + b[1] * s;
    out[3 * n.slot + 2] = center[2] + a[2] * c + b[2] * s;
  });
}

/**
 * Where a flight to `target` starts: from `cur`, except slots that were empty or held another node at the last call
 * (`ids`, updated in place), which start at their target instead of flying in from elsewhere.
 */
export function flightStart(store: GraphStore, ids: (string | undefined)[], cur: Float32Array, target: Float32Array, out: Float32Array): void {
  out.set(cur);
  for (let s = 0; s < store.capacity; s++) {
    const id = (store.node(s) as StoreNode | undefined)?.id;
    if (id === ids[s]) continue;
    ids[s] = id;
    out.set(target.subarray(3 * s, 3 * s + 3), 3 * s);
  }
}

type V3 = [number, number, number];
const cross = (p: V3, q: V3): V3 => [p[1] * q[2] - p[2] * q[1], p[2] * q[0] - p[0] * q[2], p[0] * q[1] - p[1] * q[0]];
const normalize = (v: V3): V3 => {
  const l = Math.hypot(...v) || 1;
  return [v[0] / l, v[1] / l, v[2] / l];
};

/**
 * Runs the local entity force in a module worker from the app bundle; the worker ends on `done` or when the
 * returned stop is called (window hidden, new run). The input buffers are transferred.
 */
export function runLayout(input: LayoutInput, onPositions: (positions: Float32Array, done: boolean) => void): () => void {
  const worker = new Worker(new URL('./layout.worker.ts', import.meta.url), { type: 'module' });
  worker.onmessage = (e: MessageEvent<LayoutMessage>) => {
    const done = e.data.type === 'done';
    if (done) worker.terminate();
    onPositions(e.data.positions, done);
  };
  worker.onerror = () => worker.terminate();
  worker.postMessage({ type: 'run', ...input }, [input.positions.buffer, input.anchors.buffer, input.movable.buffer, input.sizes.buffer]);
  return () => worker.terminate();
}
