import { useEffect, useState } from 'react';
import fr from '../i18n/fr.json';
import { Icon } from './Icon';

export type SaveOutcome = 'saved' | 'failed';

/** How long the toast stays: a success is a glance, a failure needs reading. */
export const TOAST_MS: Record<SaveOutcome, number> = { saved: 2000, failed: 4000 };

const bus = new EventTarget();

/** Shows the window's floating save toast (« Enregistré » or the failure); any part of the window may call it. */
export function notifySave(outcome: SaveOutcome = 'saved'): void {
  bus.dispatchEvent(new CustomEvent<SaveOutcome>('save', { detail: outcome }));
}

/** The scalloped « verified » rosette, filled with the accent, white check. */
export function VerifiedRosette({ size = 22 }: { size?: number }) {
  return (
    <svg className="verified-rosette" width={size} height={size} viewBox="0 0 24 24" aria-hidden="true">
      <path
        className="verified-rosette-body"
        d="M12 1.8l2.3 1.7 2.8-.3 1.2 2.6 2.6 1.2-.3 2.8 1.7 2.2-1.7 2.3.3 2.8-2.6 1.2-1.2 2.6-2.8-.3L12 22.2l-2.3-1.7-2.8.3-1.2-2.6-2.6-1.2.3-2.8L1.8 12l1.7-2.3-.3-2.8 2.6-1.2 1.2-2.6 2.8.3z"
      />
      <path className="verified-rosette-check" d="M7.6 12.3l3 3 5.8-6.2" />
    </svg>
  );
}

/**
 * Floating toast at the top centre of the window, over the content (never moves the layout). The
 * live region stays mounted so VoiceOver announces each save.
 */
export function SaveToast() {
  const [shown, setShown] = useState<{ outcome: SaveOutcome; n: number } | null>(null);
  useEffect(() => {
    let n = 0;
    const on = (e: Event) => setShown({ outcome: (e as CustomEvent<SaveOutcome>).detail, n: ++n });
    bus.addEventListener('save', on);
    return () => bus.removeEventListener('save', on);
  }, []);
  useEffect(() => {
    if (!shown) return;
    const id = window.setTimeout(() => setShown(null), TOAST_MS[shown.outcome]);
    return () => window.clearTimeout(id);
  }, [shown]);
  return (
    <div className="save-toast-region" role="status" aria-live="polite">
      {shown && (
        <div className="save-toast" data-outcome={shown.outcome} key={shown.n}>
          {shown.outcome === 'saved' ? <VerifiedRosette /> : <Icon name="x" size={18} />}
          <span>{shown.outcome === 'saved' ? fr.prefs.saved : fr.prefs.saveFailed}</span>
        </div>
      )}
    </div>
  );
}
