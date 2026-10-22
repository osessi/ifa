import { useState } from 'react';
import fr from '../../i18n/fr.json';

const t = fr.graph.locked;

/** The memory locked again: nothing of it stays on screen until the owner unlocks (Touch ID on the core side). */
export function LockScreen({ onUnlock }: { onUnlock: () => Promise<boolean> }) {
  const [refused, setRefused] = useState(false);
  return (
    <div className="graph-cover" role="dialog" aria-modal="true" aria-labelledby="graph-locked-title">
      <h2 id="graph-locked-title">{t.title}</h2>
      <p>{t.hint}</p>
      <button type="button" className="gi-btn gi-btn-primary" autoFocus onClick={() => void onUnlock().then((ok) => setRefused(!ok))}>
        {t.unlock}
      </button>
      {refused && <p className="graph-cover-error">{t.refused}</p>}
    </div>
  );
}
