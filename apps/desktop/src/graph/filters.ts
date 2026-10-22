import { ENTITY_KINDS, episodeSourceSchema } from '@ifa/protocol';

/** Fixed epoch of the day encoding (2020-01-01T00:00Z): float days since it stay precise to the minute in float32. */
export const BASE_DAY_MS = Date.UTC(2020, 0, 1);

/** Float days since `BASE_DAY_MS`. */
export const toDay = (ms: number): number => (ms - BASE_DAY_MS) / 86_400_000;

/** One index per entity kind, per episode source, and for day, week and month beads (a bit of `typeMask`). */
export const TYPE_INDEX: Record<string, number> = Object.fromEntries(
  [...ENTITY_KINDS, ...episodeSourceSchema.options, 'day', 'week', 'month'].map((k, i) => [k, i]),
);

export function typeMask(types: Iterable<string>): number {
  let mask = 0;
  for (const t of types) {
    const i = TYPE_INDEX[t];
    if (i !== undefined) mask |= 1 << i;
  }
  return mask;
}

/** The node's type is in the mask and its span `[firstDay, lastDay]` overlaps `[from, to]` (same rule as the shader). */
export const isVisible = (
  n: { typeIndex: number; firstDay: number; lastDay: number },
  f: { mask: number; from: number; to: number },
): boolean => (f.mask & (1 << n.typeIndex)) !== 0 && n.firstDay <= f.to && n.lastDay >= f.from;
