import { episodeSourceSchema } from '@ifa/protocol';
import { TYPE_INDEX } from './filters';

/** Aido-Hwedo's single palette: always dark (owner decision 3), whatever `prefers-color-scheme` says. */
export const THEME = {
  background: '#07080C',
  /** The glow of the disc around today. */
  glow: '#0D1020',
  label: 'rgba(236, 233, 244, 0.86)',
  colors: {
    day: '#F3C36B',
    week: '#FFD98A',
    month: '#FFD98A',
    moment: '#86B4FF',
    person: '#FF9A83',
    organization: '#F2B66D',
    topic: '#72E2BD',
    project: '#A68CFF',
    place: '#7FD49B',
    event: '#FF8F8F',
    file: '#9AA3B2',
    site: '#9AA3B2',
    app: '#9AA3B2',
    other: '#C9CED6',
  } as Record<string, string>,
  /** World diameter of a node's quad. */
  sizes: { day: 1.9, week: 3.4, month: 4.5, moment: 0.95 },
  entitySize: (importance: number) => 1.2 + 1.2 * importance,
  edgeAlpha: { fact: 0.22, mention: 0.08, co_mention: 0.12, summarizes: 0.15 },
  /** Opacity of what is outside the focus. */
  dim: 0.15,
  /** Spring of every move (fly-to, bloom, midnight step); none with reduced motion. */
  motionMs: 450,
  arm: { width: 0.35, segmentsPerUnit: 8, intensity: 0.5 },
} as const;

const SUMMARY_TYPES = new Set(['day', 'week', 'month']);
const MOMENT_TYPES = new Set<string>(episodeSourceSchema.options);

/** Type index → its name. */
const TYPE_NAME: string[] = [];
for (const [name, i] of Object.entries(TYPE_INDEX)) TYPE_NAME[i] = name;

export const isSummaryType = (typeIndex: number) => SUMMARY_TYPES.has(TYPE_NAME[typeIndex] ?? '');

/** Linear RGB of a type index (the scene's colours). */
export function typeColor(typeIndex: number, out: Float32Array, i: number): void {
  const name = TYPE_NAME[typeIndex] ?? 'other';
  const hex = THEME.colors[MOMENT_TYPES.has(name) ? 'moment' : name] ?? THEME.colors.other!;
  const n = parseInt(hex.slice(1), 16);
  // sRGB → linear, as three.js expects of shader colours.
  const lin = (c: number) => ((c /= 255) <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  out[3 * i] = lin(n >> 16);
  out[3 * i + 1] = lin((n >> 8) & 255);
  out[3 * i + 2] = lin(n & 255);
}

/** World diameter of a node of `typeIndex` and `importance`. */
export function typeSize(typeIndex: number, importance: number): number {
  const name = TYPE_NAME[typeIndex] ?? 'other';
  if (name === 'day' || name === 'week' || name === 'month') return THEME.sizes[name];
  if (MOMENT_TYPES.has(name)) return THEME.sizes.moment;
  return THEME.entitySize(importance);
}
