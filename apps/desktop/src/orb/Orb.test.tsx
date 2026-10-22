// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(() => Promise.reject(new Error('no core'))) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(() => Promise.resolve(() => undefined)) }));

import { Orb } from './Orb';
import { Crown } from './Crown';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('Orb', () => {
  it('fallback_when_no_webgl', () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    render(<Orb state="listening" label="Ifa écoute" />);
    expect(screen.getByRole('img', { name: 'Ifa écoute' })).toBeTruthy();
    expect(screen.getByTestId('orb-fallback')).toBeTruthy();
  });

  it('orb_follows_accent_live', async () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    render(<Orb state="sleeping" label="Ifa est au repos" />);
    // Let the start-up reads (accessibility preferences) settle first.
    await act(() => new Promise((r) => setTimeout(r, 0)));
    const stop = () => screen.getByTestId('orb-fallback').querySelector('stop')!.getAttribute('stop-color');
    const before = stop();
    // The settings change the root's accent (core `appearance` event): no restart needed.
    await act(async () => {
      document.documentElement.dataset.accent = 'laterite';
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(stop()).not.toBe(before);
    delete document.documentElement.dataset.accent;
  });

  it('moon_and_ringing_marks_and_decorative_preview', () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    const { container, rerender } = render(<Orb state="sleeping" label="Ifa est au repos" dnd badge={3} />);
    expect(container.querySelector('.orb-moon')).not.toBeNull();
    expect(container.querySelector('.orb-badge')!.textContent).toBe('3');
    // No more tiny « ≡ » button on the orb.
    expect(container.querySelector('button')).toBeNull();
    rerender(<Orb state="sleeping" label="Ifa est au repos" decorative />);
    expect(screen.queryByRole('img')).toBeNull();
    expect(container.querySelector('.orb-moon')).toBeNull();
  });
});

describe('Crown', () => {
  it('four_named_buttons_arrow_keys_and_actions', () => {
    const onAction = vi.fn();
    render(<Crown id="c" onAction={onAction} badge={2} autoFocus />);
    const bar = screen.getByRole('toolbar', { name: 'Actions d’Ifa' });
    const buttons = within(bar).getAllByRole('button');
    expect(buttons.map((b) => b.getAttribute('aria-label'))).toEqual(['Parler', 'Aujourd’hui (2)', 'Réglages', 'Mémoire']);
    // Opened from the keyboard: the first button has the focus, the arrows go round.
    expect(document.activeElement).toBe(buttons[0]);
    fireEvent.keyDown(buttons[0]!, { key: 'ArrowLeft' });
    expect(document.activeElement).toBe(buttons[3]);
    fireEvent.keyDown(buttons[3]!, { key: 'ArrowRight' });
    expect(document.activeElement).toBe(buttons[0]);
    fireEvent.click(buttons[2]!);
    expect(onAction).toHaveBeenCalledWith('settings');
  });
});
