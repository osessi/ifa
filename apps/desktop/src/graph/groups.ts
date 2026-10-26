import { ENTITY_KINDS, episodeSourceSchema } from '@ifa/protocol';
import { TYPE_INDEX, typeMask } from './filters';

/** The categories (the chips, the clusters, the ring's sectors, the fan's cards), and the node types each one holds. */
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
export const ALL_GROUPS = Object.keys(TYPE_GROUPS) as TypeGroup[];

/** The type mask for the categories that are on. */
export const maskOf = (on: ReadonlySet<TypeGroup>): number => typeMask(ALL_GROUPS.filter((g) => on.has(g)).flatMap<string>((g) => [...TYPE_GROUPS[g]]));

/** Category of a store slot's `typeIndex` (an empty slot's index falls in `others`). */
export const GROUP_OF_TYPE: TypeGroup[] = [];
for (const g of ALL_GROUPS) for (const type of TYPE_GROUPS[g]) GROUP_OF_TYPE[TYPE_INDEX[type]!] = g;
export const groupOfType = (typeIndex: number): TypeGroup => GROUP_OF_TYPE[typeIndex] ?? 'others';
