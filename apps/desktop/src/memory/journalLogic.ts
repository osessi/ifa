import type { AuditRow } from '@ifa/protocol';
import fr from '../i18n/fr.json';

const t = fr.memory.legba;

export type JournalFilter = keyof typeof t.filters;
export const JOURNAL_FILTERS = Object.keys(t.filters) as JournalFilter[];

const pick = (table: Record<string, string> | undefined, key: string | null): string | undefined =>
  key !== null && table && Object.hasOwn(table, key) ? table[key] : undefined;

const outcomes = t.outcomes as Record<string, Record<string, string>>;

/** French wording of a journal row; an action Ifa does not know shows as its code (plain text). */
export function journalLabel(row: AuditRow): string {
  // `hasOwn` on both tables: an action named `__proto__` must not reach Object.prototype.
  return pick(Object.hasOwn(outcomes, row.action) ? outcomes[row.action] : undefined, row.outcome) ?? pick(t.actions, row.action) ?? row.action;
}

/** « voix », « texte », « raccourci »; another trigger (a module's, say) as its code. */
export function journalTrigger(trigger: string): string {
  return pick(t.triggers, trigger) ?? trigger;
}

/** The outcome badge's text, or null when the row has no outcome Ifa knows. */
export function journalBadge(row: AuditRow): string | null {
  return pick(t.badges, row.outcome) ?? null;
}

const FILTER_OUTCOMES: Record<Exclude<JournalFilter, 'all'>, readonly string[]> = {
  approved: ['approved'],
  refused: ['refused', 'timeout'],
  blocked: ['denied'],
};

export function journalMatches(row: AuditRow, filter: JournalFilter): boolean {
  return filter === 'all' || (row.outcome !== null && FILTER_OUTCOMES[filter].includes(row.outcome));
}

export function journalTone(row: AuditRow): 'ok' | 'warn' | 'danger' | null {
  if (row.outcome === null) return null;
  if (['approved', 'allowed', 'ok'].includes(row.outcome)) return 'ok';
  if (row.outcome === 'denied') return 'danger';
  return pick(t.badges, row.outcome) ? 'warn' : null;
}
