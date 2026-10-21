import { StrictMode, type ComponentType } from 'react';
import { createRoot } from 'react-dom/client';
import './theme/tokens.css';
import './theme/base.css';
import './ui/ui.css';
import './index.css';
import { startAppearance } from './theme/theme';

/** Toutes les fenêtres chargent le même bundle ; `?view=` choisit la vue (l'orbe par défaut). */
type View = 'orb' | 'ask' | 'bubble' | 'settings' | 'enroll' | 'memory' | 'setup';

function currentView(): View {
  const v = new URLSearchParams(window.location.search).get('view');
  return v === 'ask' || v === 'bubble' || v === 'settings' || v === 'enroll' || v === 'memory' || v === 'setup' ? v : 'orb';
}

// Chaque vue n'importe que son code : la saisie et la bulle ne chargent pas le rendu 3D de l'orbe.
const views: Record<View, () => Promise<ComponentType>> = {
  orb: () => import('./App').then((m) => m.App),
  ask: () => import('./agent/AskInput').then((m) => m.AskInput),
  bubble: () => import('./agent/Bubble').then((m) => m.Bubble),
  settings: () => import('./settings/SettingsShell').then((m) => m.SettingsShell),
  // Enregistrement de l'empreinte vocale, ouvert depuis l'onglet « Voix » des réglages.
  enroll: () => import('./voice/Enroll').then((m) => m.Enroll),
  // Memory window, opened by the core once the owner has unlocked it.
  memory: () => import('./memory/MemoryView').then((m) => m.MemoryView),
  // Setup assistant, opened by the core at first launch and from the settings.
  setup: () => import('./setup/SetupView').then((m) => m.SetupView),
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
