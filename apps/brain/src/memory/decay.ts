import type { MemoryItemKind } from '@ifa/protocol';

export const HALF_LIFE_DAYS: Record<MemoryItemKind, number> = { episode: 30, fact: 180, entity: 90, summary: 365 };

const DAY_MS = 86_400_000;

/** Importance halved every half-life since `at` (latest of ts / access / sighting); computed at read time, never stored. */
export function effectiveImportance(
  i: { kind: MemoryItemKind; importance: number; pinned: boolean; at: number },
  now: number,
): number {
  if (i.pinned) return 1;
  const ageDays = Math.max(0, (now - i.at) / DAY_MS);
  const v = i.importance * 0.5 ** (ageDays / HALF_LIFE_DAYS[i.kind]);
  return Math.min(1, Math.max(0, v));
}
