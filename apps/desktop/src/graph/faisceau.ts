import { ALL_GROUPS, groupOfType, type TypeGroup } from './groups';
import type { NavContext } from './nav';
import type { GraphStore } from './store';

export interface FanCard {
  group: TypeGroup;
  /** Related node ids: the newest first for moments and summaries, the most important first otherwise. */
  ids: string[];
}

const TIMED = new Set<TypeGroup>(['moments', 'summaries']);

/**
 * Faisceau: what a focus is linked to, one card per category. A node's links are its edges; a day, week or
 * month also holds what happened in it (its days and moments) and who or what those moments mention.
 */
export function fanOf(store: GraphStore, ctx: NavContext, id: string): FanCard[] {
  const related = new Set<number>();
  const self = store.slotOf(id);
  if (self !== undefined) for (const s of store.neighbours(self)) related.add(s);
  const inside: number[] = [];
  const walk = (of: string, depth: number) => {
    for (const c of ctx.childrenOf(of)) {
      const s = store.slotOf(c.id);
      if (s !== undefined) inside.push(s);
      if (depth < 3) walk(c.id, depth + 1);
    }
  };
  walk(id, 0);
  for (const s of inside) {
    related.add(s);
    if (store.node(s).kind === 'episode') for (const n of store.neighbours(s)) if (store.node(n).kind === 'entity') related.add(n);
  }
  if (self !== undefined) related.delete(self);

  const b = store.buffers;
  const byGroup = new Map<TypeGroup, number[]>();
  for (const s of related) {
    const g = groupOfType(b.typeIndex[s]!);
    (byGroup.get(g) ?? byGroup.set(g, []).get(g)!).push(s);
  }
  return ALL_GROUPS.flatMap((group) => {
    const list = byGroup.get(group);
    if (!list) return [];
    const timed = TIMED.has(group);
    list.sort((p, q) => (timed ? b.firstDay[q]! - b.firstDay[p]! : b.importance[q]! - b.importance[p]!) || p - q);
    return [{ group, ids: list.map((s) => store.node(s).id) }];
  });
}

/** The card opened by default: the largest. */
export const defaultCard = (cards: FanCard[]): TypeGroup | null =>
  cards.reduce<FanCard | null>((best, c) => (!best || c.ids.length > best.ids.length ? c : best), null)?.group ?? null;
