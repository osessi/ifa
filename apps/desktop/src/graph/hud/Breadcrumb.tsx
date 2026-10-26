import type { CSSProperties } from 'react';
import fr from '../../i18n/fr.json';
import { labelText } from '../labels';
import type { Focus, NavAction } from '../nav';
import type { GraphStore } from '../store';

const t = fr.graph;
const DATE = /^\d{4}-\d{2}-\d{2}$/;
const dayFmt = new Intl.DateTimeFormat('fr-FR', { weekday: 'long', day: 'numeric', timeZone: 'UTC' });

/** A crumb's words: « Mémoire », « octobre », « semaine du 12 », « mardi 14 », or the item's own label. */
export function crumbLabel(f: Focus, store: GraphStore, today: string): string {
  if (f.level === 'overview') return t.root;
  const s = store.slotOf(f.id);
  if (s !== undefined) return labelText(store.node(s), Number(today.slice(0, 4)), today.slice(0, 7));
  if (DATE.test(f.id)) return dayFmt.format(Date.parse(`${f.id}T00:00:00Z`));
  return '…';
}

/** « Mémoire › octobre › semaine du 12 › mardi 14 › Appel avec Awa »: each crumb goes back there. */
export function Breadcrumb({
  stack,
  store,
  today,
  tail,
  dispatch,
  style,
}: {
  stack: Focus[];
  store: GraphStore;
  today: string;
  /** The fan's open card, after the last crumb (« › Moments »). */
  tail?: string | null;
  dispatch: (a: NavAction) => void;
  style?: CSSProperties;
}) {
  return (
    <nav className="graph-breadcrumb" aria-label={t.path} style={style}>
      {stack.length > 1 && (
        <button type="button" className="gb-back" aria-label={t.back} title={t.back} onClick={() => dispatch({ type: 'back' })}>
          ‹
        </button>
      )}
      <ol>
        {stack.map((f, i) => {
          const last = i === stack.length - 1;
          return (
            <li key={f.level === 'overview' ? 'overview' : `${i}:${f.id}`}>
              {i > 0 && <span className="gb-sep" aria-hidden="true">›</span>}
              <button
                type="button"
                className="gb-crumb plain"
                dir="auto"
                aria-current={last ? 'location' : undefined}
                disabled={last}
                onClick={() => dispatch({ type: 'crumb', index: i })}
              >
                {crumbLabel(f, store, today)}
              </button>
            </li>
          );
        })}
        {tail && (
          <li className="gb-tail">
            <span className="gb-sep" aria-hidden="true">›</span>
            {tail}
          </li>
        )}
      </ol>
    </nav>
  );
}
