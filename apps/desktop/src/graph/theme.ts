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

/**
 * The HUD's colours, set on `.graph-view` as CSS custom properties: the house tokens are remapped
 * to the graph's dark palette, so house components (ConfirmDialog, Button) and the focus ring stay
 * dark and gold inside the graph whatever the app theme, contrast or accent says (inline values
 * win over every `:root[data-theme]` rule).
 */
export const HUD_VARS = {
  '--bg': THEME.background,
  '--surface': '#12141C',
  '--surface-2': '#1B1E28',
  '--text': 'rgba(236, 233, 244, 0.92)',
  '--text-2': 'rgba(236, 233, 244, 0.58)',
  '--text-3': 'rgba(236, 233, 244, 0.4)',
  '--line': 'rgba(255, 255, 255, 0.1)',
  '--fill': 'rgba(255, 255, 255, 0.06)',
  '--fill-strong': 'rgba(255, 255, 255, 0.12)',
  '--glass-field': 'rgba(255, 255, 255, 0.06)',
  '--accent': THEME.colors.day,
  '--accent-fg': THEME.colors.day,
  '--on-accent': '#1A1408',
  '--danger': '#FF8F8F',
  '--warn': '#F2B66D',
  '--scrim': 'rgba(3, 4, 8, 0.55)',
  '--shadow-1': '0 0.5px 1px rgba(0, 0, 0, 0.4)',
  '--shadow-2': '0 18px 50px rgba(0, 0, 0, 0.45)',
  '--focus-ring-color': 'rgba(243, 195, 107, 0.7)',
  '--focus-ring': '0 0 0 2px var(--focus-ring-color)',
  /** HUD-only: the inspector's panel (opaque enough without any backdrop blur), the floating chrome. */
  '--graph-panel': 'rgba(18, 20, 28, 0.94)',
  '--graph-chrome': 'rgba(12, 14, 20, 0.72)',
  '--graph-chrome-strong': 'rgba(12, 14, 20, 0.94)',
  '--graph-hair': 'rgba(255, 255, 255, 0.08)',
  '--graph-field': 'rgba(0, 0, 0, 0.3)',
  '--graph-gold-soft': 'rgba(243, 195, 107, 0.14)',
  '--graph-gold-line': 'rgba(243, 195, 107, 0.5)',
  '--graph-gold-glow': 'rgba(243, 195, 107, 0.8)',
  '--graph-danger-soft': 'rgba(255, 143, 143, 0.14)',
  '--graph-danger-text': '#FFC4C4',
  '--graph-label': THEME.label,
  '--graph-label-shadow': 'rgba(7, 8, 12, 0.9)',
  '--graph-vignette': 'rgba(0, 0, 0, 0.55)',
  '--graph-cover': 'rgba(13, 16, 32, 0.85)',
  '--graph-hist': 'rgba(236, 233, 244, 0.28)',
  /** The timeline's spine: red to violet, as the scene's ribbon. */
  '--graph-spine': 'linear-gradient(90deg, hsl(7 75% 58%), hsl(79 75% 58%), hsl(151 75% 58%), hsl(223 75% 58%), hsl(295 75% 58%))',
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
