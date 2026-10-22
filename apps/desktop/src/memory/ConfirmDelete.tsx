import { useEffect, useRef, useState } from 'react';
import fr from '../i18n/fr.json';
import { Button } from '../ui/Button';
import { confirmDialogKey } from './memoryLogic';

const t = fr.memory.confirm;

/**
 * The definitive-delete confirmation (memory window and graph). Focus starts on « Annuler »; the destructive button
 * is never focused on open, Enter never confirms, Escape cancels, and a key already held when the dialog opened
 * (auto-repeat, or its release) does nothing. It confirms only on its own activation: a click, or Space once the
 * owner moved focus to it.
 */
export function ConfirmDelete({ text, onConfirm, onCancel }: { text: string; onConfirm: () => void | Promise<void>; onCancel: () => void }) {
  const [busy, setBusy] = useState(false);
  const del = useRef<HTMLButtonElement>(null);
  const cancelRef = useRef(onCancel);
  cancelRef.current = onCancel;

  useEffect(() => {
    // Keys pressed since the dialog opened; anything else was held from before.
    const fresh = new Set<string>();
    const onDown = (e: KeyboardEvent) => {
      if (e.repeat && !fresh.has(e.key)) {
        e.preventDefault();
        e.stopPropagation();
        return;
      }
      fresh.add(e.key);
      const action = confirmDialogKey(e.key, e.target === del.current);
      if (action) {
        e.preventDefault();
        e.stopPropagation();
      }
      if (action === 'cancel') cancelRef.current();
    };
    const onUp = (e: KeyboardEvent) => {
      if (fresh.has(e.key)) return;
      e.preventDefault();
      e.stopPropagation();
    };
    // On the window, capturing: Escape works even when focus fell to the page body.
    window.addEventListener('keydown', onDown, true);
    window.addEventListener('keyup', onUp, true);
    return () => {
      window.removeEventListener('keydown', onDown, true);
      window.removeEventListener('keyup', onUp, true);
    };
  }, []);

  return (
    <div className="mem-overlay">
      <div className="mem-dialog" role="alertdialog" aria-modal="true" aria-labelledby="mem-confirm-title" aria-describedby="mem-confirm-text">
        <h3 id="mem-confirm-title">{t.title}</h3>
        <p id="mem-confirm-text">{text}</p>
        <div className="actions">
          <button type="button" className="btn" autoFocus onClick={onCancel}>
            {t.cancel}
          </button>
          <Button
            ref={del}
            variant="destructive"
            disabled={busy}
            onClick={() => {
              setBusy(true);
              void Promise.resolve(onConfirm()).finally(() => setBusy(false));
            }}
          >
            {t.delete}
          </Button>
        </div>
      </div>
    </div>
  );
}
