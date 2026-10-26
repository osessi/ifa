import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import type { StoreNode } from './store';
import { TEXT_MAX, displayText } from './text';

const DATE = /^\d{4}-\d{2}-\d{2}$/;
const dayFmt = new Intl.DateTimeFormat('fr-FR', { weekday: 'long', day: 'numeric', timeZone: 'UTC' });
const dayMonthFmt = new Intl.DateTimeFormat('fr-FR', { day: 'numeric', month: 'long', timeZone: 'UTC' });
const monthFmt = new Intl.DateTimeFormat('fr-FR', { month: 'long', timeZone: 'UTC' });
const monthYearFmt = new Intl.DateTimeFormat('fr-FR', { month: 'long', year: 'numeric', timeZone: 'UTC' });

/**
 * A node's label: « mardi 14 », « semaine du 12 » (« semaine du 9 mars » outside `thisMonth`, `YYYY-MM`),
 * « octobre » for the beads, else its own (plain) label.
 */
export function labelText(n: StoreNode, thisYear: number, thisMonth = ''): string {
  if (n.kind === 'month' && /^\d{4}-\d{2}$/.test(n.label)) {
    const at = Date.parse(`${n.label}-01T00:00:00Z`);
    return (Number(n.label.slice(0, 4)) === thisYear ? monthFmt : monthYearFmt).format(at);
  }
  if (n.kind === 'summary' && DATE.test(n.label)) {
    const at = Date.parse(`${n.label}T00:00:00Z`);
    if (n.subkind !== 'week') return dayFmt.format(at);
    // Out of the current month, a week names its month (« semaine du 9 mars »).
    const day = n.label.slice(0, 7) === thisMonth ? String(Number(n.label.slice(8))) : dayMonthFmt.format(at);
    return fmt(fr.graph.weekOf, { day });
  }
  return displayText(n.label, TEXT_MAX.label);
}
