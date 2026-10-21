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
 * ignores Enter.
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
