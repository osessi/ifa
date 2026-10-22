/** The spiral of time: today at the centre, older days winding outward, compressed by age. */

const DAY_MS = 86_400_000;

// shortcut: constants tuned on the owner bench (Task 12); change them there, not per call.
/** Radius of today's bead. */
export const R0 = 2.5;
/** Radius gained per radian (turn spacing 2πB ≈ 7.5). */
export const B = 1.2;
/** Length of the arm per unit of arc (one recent day). */
export const ARC = 1.9;

/** Day keys (`YYYY-MM-DD`) by time zone. */
const formats = new Map<string, Intl.DateTimeFormat>();
function format(timeZone: string): Intl.DateTimeFormat {
  let f = formats.get(timeZone);
  if (!f) {
    f = new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' });
    formats.set(timeZone, f);
  }
  return f;
}

/** Local wall-clock fields of `ms` in `timeZone`. */
function wall(ms: number, timeZone: string): Record<string, number> {
  const out: Record<string, number> = {};
  for (const p of format(timeZone).formatToParts(ms)) if (p.type !== 'literal') out[p.type] = Number(p.value);
  return out;
}

const keyDate = (key: string) => Date.parse(`${key}T00:00:00Z`);

/** Whole local days from `dayKey` to `today` (calendar arithmetic: a DST day still counts as one). */
export const ageOf = (dayKey: string, today: string): number => Math.round((keyDate(today) - keyDate(dayKey)) / DAY_MS);

/** The local day (`YYYY-MM-DD`) of `ms` in `timeZone`. */
export function dayKeyOf(ms: number, timeZone: string): string {
  const w = wall(ms, timeZone);
  return `${String(w.year).padStart(4, '0')}-${String(w.month).padStart(2, '0')}-${String(w.day).padStart(2, '0')}`;
}

/** Offset of `timeZone` from UTC at `ms` (local wall clock minus UTC), whole seconds. */
function offsetAt(ms: number, timeZone: string): number {
  const t = Math.floor(ms / 1000) * 1000;
  const w = wall(t, timeZone);
  return Date.UTC(w.year!, w.month! - 1, w.day!, w.hour!, w.minute!, w.second!) - t;
}

/** Time left until the next local midnight in `timeZone` (the spiral re-anchors then). */
export function msUntilNextMidnight(now: number, timeZone: string): number {
  const tomorrow = keyDate(dayKeyOf(now, timeZone)) + DAY_MS;
  // Local midnight as UTC: the offset taken at a first guess, then at the result (DST changes at night).
  let t = tomorrow - offsetAt(tomorrow, timeZone);
  t = tomorrow - offsetAt(t, timeZone);
  return t - now;
}

/** Compressed arc parameter: one unit per day for 4 weeks, ⅓ to 26 weeks, 1/10 beyond (continuous, increasing). */
export function arcOf(age: number): number {
  if (age <= 28) return age;
  if (age <= 182) return 28 + (age - 28) / 3;
  return 28 + 154 / 3 + (age - 182) / 10;
}

/** Inverse of `arcOf`. */
export function ageOfArc(u: number): number {
  if (u <= 28) return Math.max(0, u);
  if (u <= 28 + 154 / 3) return 28 + 3 * (u - 28);
  return 182 + 10 * (u - 28 - 154 / 3);
}

/** The age on the arm nearest the disc point `(x, z)` (a click on the disc). */
export function ageAtPoint(x: number, z: number): number {
  // θ is the angle plus whole turns; the turn is the one whose radius R0 + Bθ is closest to the point's.
  const radius = Math.hypot(x, z);
  if (radius < R0) return 0;
  const phi = Math.atan2(z, x);
  const turns = Math.round(((radius - R0) / B - phi) / (2 * Math.PI));
  const theta = Math.max(0, phi + 2 * Math.PI * turns);
  const r = R0 + B * theta;
  return ageOfArc((r * r - R0 * R0) / (2 * B * ARC));
}

/** Point `u` along an Archimedean spiral of near-constant spacing along the arm, written at `out[3i..3i+2]`. */
export function spiralPoint(u: number, out: Float32Array, i: number): void {
  const theta = (-R0 + Math.sqrt(R0 * R0 + 2 * B * ARC * u)) / B;
  const r = R0 + B * theta;
  out[3 * i] = r * Math.cos(theta);
  out[3 * i + 1] = 0;
  out[3 * i + 2] = r * Math.sin(theta);
}

export const LOD = { DAY: 0, WEEK: 1, MONTH: 2 } as const;
export type Lod = (typeof LOD)[keyof typeof LOD];
/** Camera distance beyond which old rings show month clusters instead of week beads. */
export const NEAR_MONTH = 60;
/** Camera distance under which old day beads and moments show. */
export const NEAR_DAY = 25;
const RECENT_DAYS = 28;
const OLD_DAYS = 182;

/** Level of detail of a node; `age` is that of its (newest) day. */
export function lodOf(kind: 'episode' | 'day' | 'week' | 'entity' | 'month', age: number): Lod {
  if (kind === 'month') return LOD.MONTH;
  if (kind === 'week') return LOD.WEEK;
  if (kind === 'entity') return age <= RECENT_DAYS ? LOD.DAY : LOD.WEEK;
  return LOD.DAY;
}

/** Whether a node of `level` and `age` shows from `camDistance` (the shader applies the same rule). */
export function lodVisible(level: number, age: number, camDistance: number): boolean {
  const far = age > OLD_DAYS && camDistance > NEAR_MONTH;
  if (level === LOD.MONTH) return far;
  if (level === LOD.WEEK) return !far;
  return age <= RECENT_DAYS || camDistance < NEAR_DAY;
}
