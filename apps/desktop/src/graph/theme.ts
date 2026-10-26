import type { TypeGroup } from './groups';

/** The memory graph's single palette: always dark (owner decision 3), whatever `prefers-color-scheme` says. */
export const THEME = {
  background: '#0A0F15',
  /** Brass: the owner at the centre, the accent, the selection. */
  brass: { light: '#F6E2B3', base: '#D4AF6A', deep: '#6E5428', text: '#F1D9A6', ink: '#1B1408' },
  /** One colour per category (the chips, the clusters, the ring's sectors, the fan's cards), and its shade. */
  groups: {
    person: { color: '#F07A6A', deep: '#7A2A22' },
    organization: { color: '#F2A65A', deep: '#7A4A16' },
    project: { color: '#9B8CFF', deep: '#3A2E8A' },
    topic: { color: '#4FD1C5', deep: '#145C56' },
    place: { color: '#7BD88F', deep: '#245C30' },
    moments: { color: '#7AA2FF', deep: '#22397A' },
    summaries: { color: '#D4AF6A', deep: '#6E5428' },
    others: { color: '#9AA3B2', deep: '#3A414C' },
  } satisfies Record<TypeGroup, { color: string; deep: string }>,
  /** Canvas strokes and dust (alpha is set apart, with `globalAlpha`). */
  white: '#FFFFFF',
  /** Opacities of the constellation's lines. */
  alpha: { core: 0.35, hub: 0.16, cross: 0.05 },
} as const;

/**
 * The HUD's colours, set on `.graph-view` as CSS custom properties: the house tokens are remapped
 * to the graph's dark palette, so house components (ConfirmDialog, Button) and the focus ring stay
 * dark and brass inside the graph whatever the app theme, contrast or accent says (inline values
 * win over every `:root[data-theme]` rule).
 */
export const HUD_VARS = {
  '--bg': THEME.background,
  '--surface': '#121A21',
  '--surface-2': '#1A242D',
  '--text': '#E8ECF1',
  '--text-2': '#8A94A3',
  '--text-3': 'rgba(232, 236, 241, 0.4)',
  '--line': 'rgba(255, 255, 255, 0.1)',
  '--fill': 'rgba(255, 255, 255, 0.05)',
  '--fill-strong': 'rgba(255, 255, 255, 0.1)',
  '--glass-field': 'rgba(255, 255, 255, 0.05)',
  '--accent': THEME.brass.base,
  '--accent-fg': THEME.brass.text,
  '--on-accent': THEME.brass.ink,
  '--danger': '#F08B7E',
  '--warn': '#F2A65A',
  '--scrim': 'rgba(3, 4, 8, 0.55)',
  '--shadow-1': '0 0.5px 1px rgba(0, 0, 0, 0.4)',
  '--shadow-2': '0 18px 50px rgba(0, 0, 0, 0.45)',
  '--focus-ring-color': 'rgba(212, 175, 106, 0.75)',
  '--focus-ring': '0 0 0 2px var(--focus-ring-color)',
  /** HUD-only: panels opaque enough without any backdrop blur, the floating chrome. */
  '--graph-stage': 'radial-gradient(ellipse 70% 70% at 50% 45%, #111C25 0%, #0A0F15 60%, #06090D 100%)',
  '--graph-panel': 'rgba(18, 26, 33, 0.94)',
  '--graph-chrome': 'rgba(255, 255, 255, 0.05)',
  '--graph-chrome-strong': 'rgba(14, 20, 26, 0.96)',
  '--graph-bar': 'rgba(18, 26, 33, 0.86)',
  '--graph-hair': 'rgba(255, 255, 255, 0.08)',
  '--graph-hair-strong': 'rgba(255, 255, 255, 0.12)',
  '--graph-field': 'rgba(0, 0, 0, 0.3)',
  '--graph-soft-text': '#C9D1DB',
  '--graph-item-text': '#DDE3EA',
  '--graph-gold-soft': 'rgba(212, 175, 106, 0.16)',
  '--graph-gold-line': 'rgba(241, 217, 166, 0.6)',
  '--graph-gold-glow': 'rgba(212, 175, 106, 0.4)',
  '--graph-gold-card': 'linear-gradient(135deg, rgba(212, 175, 106, 0.32), rgba(120, 90, 40, 0.22))',
  '--graph-card': 'linear-gradient(135deg, rgba(255, 255, 255, 0.07), rgba(255, 255, 255, 0.02))',
  '--graph-danger-soft': 'rgba(240, 139, 126, 0.14)',
  '--graph-danger-text': '#F8B4AA',
  '--graph-orb-hi': '#FFFFFF',
  '--graph-brass-light': THEME.brass.light,
  '--graph-brass': THEME.brass.base,
  '--graph-brass-deep': THEME.brass.deep,
  '--graph-label-shadow': 'rgba(0, 0, 0, 0.9)',
  '--graph-ring': 'rgba(255, 255, 255, 0.06)',
  '--graph-ring-brass': 'rgba(212, 175, 106, 0.2)',
  '--graph-shadow-card': '0 10px 30px rgba(0, 0, 0, 0.35)',
  '--graph-cover': 'rgba(17, 28, 37, 0.9)',
  '--graph-hist': 'rgba(255, 255, 255, 0.14)',
} as const;
