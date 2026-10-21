import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { Enroll } from './voice/Enroll';
import { VoiceSettings } from './voice/VoiceSettings';
import './index.css';

/** One bundle, three windows: the orb, and the voice windows opened by the core (`?view=`). */
function Root() {
  const view = new URLSearchParams(window.location.search).get('view');
  if (view === 'settings') return <VoiceSettings />;
  if (view === 'enroll') return <Enroll />;
  return <App />;
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
