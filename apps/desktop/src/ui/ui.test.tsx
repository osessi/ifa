// @vitest-environment jsdom
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { Button } from './Button';
import { ConfirmDialog } from './ConfirmDialog';
import { DuMarks } from './DuMarks';
import { Field } from './Field';
import { Icon } from './Icon';
import { PlainText } from './PlainText';
import { ProgressRing } from './ProgressRing';
import { Segmented } from './Segmented';
import { SaveToast, TOAST_MS, notifySave } from './SaveToast';
import { Switch } from './Switch';
import { Wordmark } from './Wordmark';

afterEach(cleanup);

// jsdom has no modal dialogs yet: the smallest stand-in for what ConfirmDialog uses.
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

describe('Button', () => {
  it('destructive_button_ignores_enter_and_is_never_default', () => {
    const onClick = vi.fn();
    render(
      <>
        <Button variant="secondary">Annuler</Button>
        <Button variant="destructive" onClick={onClick}>
          Supprimer
        </Button>
      </>,
    );
    const del = screen.getByRole('button', { name: 'Supprimer' });
    expect(del.getAttribute('type')).toBe('button');
    expect(document.activeElement).not.toBe(del);
    del.focus();
    // Enter is refused (the browser would turn it into a click); click and Space still work.
    expect(fireEvent.keyDown(del, { key: 'Enter' })).toBe(false);
    expect(fireEvent.keyDown(del, { key: ' ' })).toBe(true);
    fireEvent.click(del);
    expect(onClick).toHaveBeenCalledTimes(1);
    // @ts-expect-error a destructive button cannot take the initial focus
    void (<Button variant="destructive" autoFocus />);
  });

  it('every button is type="button"', () => {
    render(
      <form>
        <Button variant="primary">OK</Button>
      </form>,
    );
    expect(screen.getByRole('button', { name: 'OK' }).getAttribute('type')).toBe('button');
  });
});

describe('ConfirmDialog', () => {
  function Harness({ onConfirm, onCancel }: { onConfirm: () => void; onCancel: () => void }) {
    const [open, setOpen] = useState(true);
    return open ? (
      <ConfirmDialog
        title="Supprimer ce souvenir ?"
        body="Cette action est irréversible."
        confirmLabel="Supprimer définitivement"
        destructive
        onConfirm={onConfirm}
        onCancel={() => {
          onCancel();
          setOpen(false);
        }}
      />
    ) : null;
  }

  it('confirm_dialog_focuses_cancel_and_escape_cancels', () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();
    render(<Harness onConfirm={onConfirm} onCancel={onCancel} />);
    const dialog = screen.getByRole('alertdialog', { name: 'Supprimer ce souvenir ?' });
    expect(dialog.getAttribute('aria-describedby')).toBeTruthy();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Annuler' }));
    const del = screen.getByRole('button', { name: 'Supprimer définitivement' });
    expect(fireEvent.keyDown(del, { key: 'Enter' })).toBe(false);
    expect(onConfirm).not.toHaveBeenCalled();
    // Escape on the dialog fires its `cancel` event.
    fireEvent(dialog, new Event('cancel', { cancelable: true }));
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onConfirm).not.toHaveBeenCalled();
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('confirm_dialog_ignores_a_key_held_before_it_opened', () => {
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} onCancel={() => undefined} />);
    const del = screen.getByRole('button', { name: 'Supprimer définitivement' });
    del.focus();
    // Space held since before the dialog: its auto-repeat and its release are swallowed.
    expect(fireEvent.keyDown(del, { key: ' ', repeat: true })).toBe(false);
    expect(fireEvent.keyUp(del, { key: ' ' })).toBe(false);
    // Escape held the same way does not cancel either (its repeat never reaches the dialog).
    expect(fireEvent.keyDown(del, { key: 'Escape', repeat: true })).toBe(false);
    // A fresh press goes through: Space on the focused button keeps its default.
    expect(fireEvent.keyDown(del, { key: ' ' })).toBe(true);
    expect(fireEvent.keyDown(del, { key: ' ', repeat: true })).toBe(true);
    expect(fireEvent.keyUp(del, { key: ' ' })).toBe(true);
    // Enter, even fresh, never confirms.
    expect(fireEvent.keyDown(del, { key: 'Enter' })).toBe(false);
    expect(onConfirm).not.toHaveBeenCalled();
    fireEvent.click(del);
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it('confirms only on its own button', () => {
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} onCancel={() => undefined} />);
    fireEvent.click(screen.getByRole('button', { name: 'Supprimer définitivement' }));
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });
});

describe('controls', () => {
  it('switch_has_role_and_name', () => {
    const onChange = vi.fn();
    render(<Switch label="Démarrer avec le Mac" hint="Ifa se lance à l’ouverture de session." checked={false} onChange={onChange} />);
    const sw = screen.getByRole('switch', { name: 'Démarrer avec le Mac' });
    expect(sw.getAttribute('aria-checked')).toBe('false');
    const hint = document.getElementById(sw.getAttribute('aria-describedby')!);
    expect(hint?.textContent).toBe('Ifa se lance à l’ouverture de session.');
    fireEvent.click(sw);
    expect(onChange).toHaveBeenCalledWith(true);
  });

  it('segmented_arrow_keys', () => {
    function Theme() {
      const [v, setV] = useState<'system' | 'light' | 'dark'>('system');
      return (
        <Segmented
          label="Apparence"
          value={v}
          onChange={setV}
          options={[
            { value: 'system', label: 'Auto' },
            { value: 'light', label: 'Clair' },
            { value: 'dark', label: 'Sombre' },
          ]}
        />
      );
    }
    render(<Theme />);
    screen.getByRole('radiogroup', { name: 'Apparence' });
    const auto = screen.getByRole('radio', { name: 'Auto' });
    expect(auto.getAttribute('aria-checked')).toBe('true');
    expect(screen.getByRole('radio', { name: 'Clair' }).tabIndex).toBe(-1);
    fireEvent.keyDown(auto, { key: 'ArrowRight' });
    const light = screen.getByRole('radio', { name: 'Clair' });
    expect(light.getAttribute('aria-checked')).toBe('true');
    expect(document.activeElement).toBe(light);
    fireEvent.keyDown(light, { key: 'ArrowLeft' });
    fireEvent.keyDown(screen.getByRole('radio', { name: 'Auto' }), { key: 'ArrowLeft' });
    expect(screen.getByRole('radio', { name: 'Sombre' }).getAttribute('aria-checked')).toBe('true');
  });

  it('field wires label, hint and error', () => {
    render(
      <Field label="Prénom" hint="Ifa vous appelle ainsi." error="Trop long">
        <input />
      </Field>,
    );
    const input = screen.getByRole('textbox', { name: 'Prénom' });
    expect(input.getAttribute('aria-invalid')).toBe('true');
    const described = input.getAttribute('aria-describedby')!.split(' ').map((id) => document.getElementById(id)?.textContent);
    expect(described).toEqual(['Ifa vous appelle ainsi.', 'Trop long']);
  });

  it('progress_ring_reports_value', () => {
    const { rerender } = render(<ProgressRing value={0.42} label="Téléchargement" />);
    const ring = screen.getByRole('progressbar', { name: 'Téléchargement' });
    expect(ring.getAttribute('aria-valuenow')).toBe('42');
    rerender(<ProgressRing value={null} label="Téléchargement" />);
    expect(screen.getByRole('progressbar').hasAttribute('aria-valuenow')).toBe(false);
  });

  it('icon is hidden without a label', () => {
    const { container } = render(<Icon name="mic" />);
    expect(container.querySelector('svg')?.getAttribute('aria-hidden')).toBe('true');
    render(<Icon name="search" label="Rechercher" />);
    screen.getByRole('img', { name: 'Rechercher' });
  });
});

describe('PlainText', () => {
  it('plain_text_strips_bidi_and_markup', () => {
    const { container } = render(<PlainText value={'\u202Eabc<img src=x onerror=1>'} />);
    const bdi = container.firstElementChild!;
    expect(bdi.tagName).toBe('BDI');
    expect(bdi.getAttribute('dir')).toBe('auto');
    expect(bdi.children).toHaveLength(0);
    expect(container.querySelector('img')).toBeNull();
    expect(bdi.textContent).toBe('abc<img src=x onerror=1>');
    expect(bdi.textContent).not.toContain('\u202E');
  });

  it('plain_text_multiline_keeps_lines', () => {
    const { container } = render(<PlainText value={'Bonjour‮ Awa\n​Deux  lignes'} max={Infinity} multiline />);
    expect(container.firstElementChild!.textContent).toBe('Bonjour Awa\nDeux lignes');
  });

  it('cuts long text with an ellipsis', () => {
    const { container } = render(<PlainText value={'é'.repeat(300)} max={10} />);
    // Step 8's rule (graph/text.ts): `max` graphemes kept, then « … ».
    expect(container.textContent).toBe(`${'é'.repeat(10)}…`);
  });
});

describe('identity', () => {
  it('du_marks_fill_count', () => {
    const { container } = render(<DuMarks marks={[1, 2, 1, 1, 2, 2, 1, 1]} filled={3} />);
    const marks = container.querySelectorAll('.ui-du-mark');
    expect(marks).toHaveLength(8);
    expect(container.querySelectorAll('.ui-du-mark[data-filled]')).toHaveLength(3);
    // A double mark draws two strokes, a single one draws one.
    expect(marks[1].querySelectorAll('rect')).toHaveLength(2);
    expect(marks[0].querySelectorAll('rect')).toHaveLength(1);
  });

  it('du_marks_hidden_from_voiceover_without_label', () => {
    const { container } = render(<DuMarks filled={2} />);
    expect(container.querySelector('svg')?.getAttribute('aria-hidden')).toBe('true');
    render(<DuMarks filled={2} label="Étape 2 sur 8" />);
    screen.getByRole('img', { name: 'Étape 2 sur 8' });
  });

  it('wordmark shows the name once, the mark is decorative', () => {
    const { container } = render(<Wordmark size={17} />);
    expect(container.textContent).toBe('Ifa');
    expect(container.querySelector('svg')?.getAttribute('aria-hidden')).toBe('true');
  });

  it('icon_set_complete', () => {
    const conf = Object.values(
      import.meta.glob<{ bundle: { icon: string[] } }>('../../src-tauri/tauri.conf.json', { eager: true, import: 'default' }),
    )[0];
    const present = Object.keys(import.meta.glob('../../src-tauri/icons/*', { query: '?url' })).map((p) =>
      p.replace('../../src-tauri/', ''),
    );
    expect(conf.bundle.icon.length).toBeGreaterThan(0);
    expect(conf.bundle.icon.filter((f) => !present.includes(f))).toEqual([]);
  });
});

describe('SaveToast', () => {
  it('floats_the_saved_rosette_then_leaves', () => {
    vi.useFakeTimers();
    try {
      render(<SaveToast />);
      const region = screen.getByRole('status');
      // Fixed over the content: the region never takes room in the layout.
      expect(region.className).toBe('save-toast-region');
      expect(region.getAttribute('aria-live')).toBe('polite');
      expect(region.textContent).toBe('');
      act(() => notifySave());
      expect(region.textContent).toBe('Enregistré');
      expect(region.querySelector('.verified-rosette')).not.toBeNull();
      act(() => void vi.advanceTimersByTime(TOAST_MS.saved - 1));
      expect(region.textContent).toBe('Enregistré');
      act(() => void vi.advanceTimersByTime(1));
      expect(region.textContent).toBe('');
    } finally {
      vi.useRealTimers();
    }
  });

  it('a_failure_shows_longer_without_the_rosette', () => {
    vi.useFakeTimers();
    try {
      render(<SaveToast />);
      act(() => notifySave('failed'));
      const region = screen.getByRole('status');
      expect(region.textContent).toBe('Échec de l’enregistrement');
      expect(region.querySelector('.verified-rosette')).toBeNull();
      act(() => void vi.advanceTimersByTime(TOAST_MS.saved));
      expect(region.textContent).not.toBe('');
    } finally {
      vi.useRealTimers();
    }
  });
});
