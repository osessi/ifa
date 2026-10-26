import { StrictMode, type ComponentType } from 'react';
import { createRoot } from 'react-dom/client';
import './theme/tokens.css';
import './theme/base.css';
import './ui/ui.css';
import { galleryEnabled } from './dev/galleryEnabled';
import { benchParams } from './graph/bench/bench';
import './index.css';
import { startAppearance } from './theme/theme';

/** Toutes les fenêtres chargent le même bundle ; `?view=` choisit la vue (l'orbe par défaut). */
type View = 'orb' | 'ask' | 'bubble' | 'settings' | 'enroll' | 'panel' | 'alerts' | 'band' | 'memory' | 'graph' | 'setup' | 'whatsnew' | 'zone-overlay' | 'zone-editor' | 'meetings' | 'gallery';

function currentView(): View {
  if (galleryEnabled(import.meta.env.DEV, window.location.search)) return 'gallery';
  const v = new URLSearchParams(window.location.search).get('view');
  const known: readonly string[] = ['ask', 'bubble', 'settings', 'enroll', 'panel', 'alerts', 'band', 'memory', 'graph', 'setup', 'whatsnew', 'zone-overlay', 'zone-editor', 'meetings'];
  return v !== null && known.includes(v) ? (v as View) : 'orb';
}

// Dev builds only: `?view=graph&bench=<entities>x<episodes>x<days>` opens the graph bench (production ignores it).
const bench = import.meta.env.DEV ? benchParams(window.location.search, import.meta.env.DEV) : null;

// Chaque vue n'importe que son code : la saisie et la bulle ne chargent pas le rendu 3D de l'orbe.
const views: Record<View, () => Promise<ComponentType>> = {
  orb: () => import('./App').then((m) => m.App),
  ask: () => import('./agent/AskInput').then((m) => m.AskInput),
  bubble: () => import('./agent/Bubble').then((m) => m.Bubble),
  settings: () => import('./settings/SettingsShell').then((m) => m.SettingsShell),
  // Enregistrement de l'empreinte vocale, ouvert depuis l'onglet « Voix » des réglages.
  enroll: () => import('./voice/Enroll').then((m) => m.Enroll),
  // Daily panel (orb button) and reminder alert cards.
  panel: () => import('./daily/Panel').then((m) => m.Panel),
  alerts: () => import('./daily/Alerts').then((m) => m.Alerts),
  // The band at the top centre: live activities (dictation, meeting, call, drop, update).
  band: () => import('./band/Band').then((m) => m.Band),
  // Memory window, opened by the core once the owner has unlocked it.
  memory: () => import('./memory/MemoryView').then((m) => m.MemoryView),
  // Aido-Hwedo, the 3D memory graph (same unlock as the memory window).
  graph: () =>
    import.meta.env.DEV && bench
      ? import('./graph/bench/BenchView').then((m) => () => <m.BenchView params={bench} />)
      : import('./graph/hud/GraphView').then((m) => m.GraphView),
  // Setup assistant, opened by the core at first launch and from the settings.
  setup: () => import('./setup/SetupView').then((m) => m.SetupView),
  // « Quoi de neuf », opened once by the core after an update.
  whatsnew: () => import('./updates/WhatsNew').then((m) => m.WhatsNew),
  // Zone capture: the overlay over the screen, then the editor (annotate, paste, ask Ifa).
  'zone-overlay': () => import('./zone/ZoneOverlay').then((m) => m.ZoneOverlay),
  'zone-editor': () => import('./zone/ZoneEditor').then((m) => m.ZoneEditor),
  // Meeting notes, opened from the panel after the memory's unlock.
  meetings: () => import('./meetings/MeetingsView').then((m) => m.MeetingsView),
  // Dev builds only: every window and state on a fake core, for the owner's visual review.
  gallery: () => (import.meta.env.DEV ? import('./dev/Gallery').then((m) => m.Gallery) : Promise.reject(new Error('dev only'))),
};

const view = currentView();
document.documentElement.dataset.view = view;
// Pas de menu contextuel du navigateur (« Recharger », « Inspecter ») dans l'interface ;
// les champs gardent le leur (coller une clé, par exemple).
window.addEventListener('contextmenu', (e) => {
  const t = e.target;
  if (!(t instanceof HTMLInputElement || t instanceof HTMLTextAreaElement)) e.preventDefault();
});

// Theme, accent and accessibility preferences are on the root before the first paint.
void Promise.all([views[view](), startAppearance()]).then(([Root]) => {
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <Root />
    </StrictMode>,
  );
});
