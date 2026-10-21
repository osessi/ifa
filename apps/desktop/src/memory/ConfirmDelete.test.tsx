// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ConfirmDelete } from './ConfirmDelete';

afterEach(cleanup);

describe('ConfirmDelete', () => {
  it('confirm_not_default_focused', () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();
    render(<ConfirmDelete text="Supprimer définitivement 1 fait ? Cette action est irréversible." onConfirm={onConfirm} onCancel={onCancel} />);
    const cancel = screen.getByRole('button', { name: 'Annuler' });
    const del = screen.getByRole('button', { name: 'Supprimer définitivement' });
    expect(document.activeElement).toBe(cancel);

    // Enter never confirms: neither on the dialog nor on the destructive button itself.
    fireEvent.keyDown(document.activeElement!, { key: 'Enter' });
    del.focus();
    fireEvent.keyDown(del, { key: 'Enter' });
    expect(onConfirm).not.toHaveBeenCalled();

    // A key held down since before the dialog opened (auto-repeat, or its release) does nothing.
    fireEvent.keyDown(del, { key: ' ', repeat: true });
    fireEvent.keyUp(del, { key: ' ' });
    expect(onConfirm).not.toHaveBeenCalled();

    fireEvent.click(del);
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onCancel).not.toHaveBeenCalled();
  });

  it('escape_cancels', () => {
    const onCancel = vi.fn();
    render(<ConfirmDelete text="x" onConfirm={() => undefined} onCancel={onCancel} />);
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onCancel).toHaveBeenCalledTimes(1);
  });
});
