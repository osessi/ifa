import type { CSSProperties } from 'react';
import fr from '../../i18n/fr.json';
import { ALL_GROUPS, type TypeGroup } from '../groups';
import { THEME } from '../theme';

const t = fr.graph.types;

/** Category chips: Personnes, Organisations, Projets, Sujets, Lieux, Moments, Résumés, Autres. */
export function TypeFilter({ on, onChange, style }: { on: ReadonlySet<TypeGroup>; onChange: (on: Set<TypeGroup>) => void; style?: CSSProperties }) {
  return (
    <div className="graph-types" role="group" aria-label={t.label} style={style}>
      {ALL_GROUPS.map((g) => (
        <button
          key={g}
          type="button"
          className="gt-chip"
          style={{ '--dot': THEME.groups[g].color } as CSSProperties}
          aria-pressed={on.has(g)}
          onClick={() => {
            const next = new Set(on);
            if (next.has(g)) next.delete(g);
            else next.add(g);
            onChange(next);
          }}
        >
          {t[g]}
        </button>
      ))}
    </div>
  );
}
