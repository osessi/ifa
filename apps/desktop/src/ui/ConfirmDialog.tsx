import { useEffect, useId, useRef, useState } from 'react';
import fr from '../i18n/fr.json';
import { Button } from './Button';

interface Props {
  title: string;
  body: string;
  confirmLabel: string;
  /** May return a promise: the confirm button stays disabled until it settles. */
  onConfirm: () => void | Promise<void>;
  onCancel: () => void;
  destructive: true;
}

/**
 * Modal confirmation of a destructive action (native `<dialog>`, the window behind is inert).
 * « Annuler » has the focus, Escape cancels, the destructive button is never the default and
 * ignores Enter, and a key already held when the dialog opened (its auto-repeat, then its
 * release) does nothing: it confirms only on its own click, or Space once focus moved to it.
 */
export function ConfirmDialog({ title, body, confirmLabel, onConfirm, onCancel }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const [busy, setBusy] = useState(false);
  const titleId = useId();
  const bodyId = useId();

  useEffect(() => {
    const d = dialog.current;
    if (d && !d.open) d.showModal();
    cancel.current?.focus();
    return () => d?.close();
  }, []);

  useEffect(() => {
    // Keys pressed since the dialog opened; any other key was held from before.
    const fresh = new Set<string>();
    const swallow = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
    };
    const onDown = (e: KeyboardEvent) => {
      if (e.repeat && !fresh.has(e.key)) return swallow(e);
      fresh.add(e.key);
    };
    const onUp = (e: KeyboardEvent) => {
      if (!fresh.has(e.key)) swallow(e);
    };
    // Capturing on the window: the dialog's buttons never see a held key.
    window.addEventListener('keydown', onDown, true);
    window.addEventListener('keyup', onUp, true);
    return () => {
      window.removeEventListener('keydown', onDown, true);
      window.removeEventListener('keyup', onUp, true);
    };
  }, []);

  const confirm = () => {
    const pending = onConfirm();
    if (!pending) return;
    setBusy(true);
    void pending.finally(() => setBusy(false));
  };

  return (
    <dialog
      ref={dialog}
      className="ui-dialog"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby={titleId}
      aria-describedby={bodyId}
      onCancel={(e) => {
        // Escape: the parent closes the dialog by unmounting it.
        e.preventDefault();
        onCancel();
      }}
    >
      <h2 id={titleId} className="ui-dialog-title">
        {title}
      </h2>
      <p id={bodyId} className="ui-dialog-body">
        {body}
      </p>
      <div className="ui-dialog-actions">
        <Button variant="secondary" ref={cancel} onClick={onCancel}>
          {fr.ui.cancel}
        </Button>
        <Button variant="destructive" disabled={busy} onClick={confirm}>
          {confirmLabel}
        </Button>
      </div>
    </dialog>
  );
}
