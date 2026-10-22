import { ENTITY_KINDS, episodeSourceSchema } from '@ifa/protocol';
import type { CSSProperties } from 'react';
import fr from '../../i18n/fr.json';
import { typeMask } from '../filters';
import { THEME } from '../theme';

const t = fr.graph.types;

/** The chips, and the node types each one shows. */
export const TYPE_GROUPS = {
  person: ['person'],
  organization: ['organization'],
  project: ['project'],
  topic: ['topic'],
  place: ['place'],
  moments: [...episodeSourceSchema.options],
  summaries: ['day', 'week', 'month'],
  others: ENTITY_KINDS.filter((k) => !['person', 'organization', 'project', 'topic', 'place'].includes(k)),
} as const;
export type TypeGroup = keyof typeof TYPE_GROUPS;
const DOT: Record<TypeGroup, string> = { person: 'person', organization: 'organization', project: 'project', topic: 'topic', place: 'place', moments: 'moment', summaries: 'day', others: 'other' };
export const ALL_GROUPS = Object.keys(TYPE_GROUPS) as TypeGroup[];

/** The shader's type mask for the chips that are on. */
export const maskOf = (on: ReadonlySet<TypeGroup>): number => typeMask(ALL_GROUPS.filter((g) => on.has(g)).flatMap<string>((g) => [...TYPE_GROUPS[g]]));

/** Segmented chips: Personnes, Organisations, Projets, Sujets, Lieux, Moments, Résumés, Autres. */
export function TypeFilter({ on, onChange, style }: { on: ReadonlySet<TypeGroup>; onChange: (on: Set<TypeGroup>) => void; style?: CSSProperties }) {
  return (
    <div className="graph-types" role="group" aria-label={t.label} style={style}>
      {ALL_GROUPS.map((g) => (
        <button
          key={g}
          type="button"
          className="gt-chip"
          style={{ '--dot': THEME.colors[DOT[g]] } as CSSProperties}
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
