// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(() => Promise.reject(new Error('no core'))) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(() => Promise.resolve(() => undefined)) }));

import { Orb } from './Orb';
import { Crown } from './Crown';
import { CROSS_LAYOUT } from './crownLogic';
import { SETTLE_MS, StatePreview } from './StatePreview';
import { invoke } from '@tauri-apps/api/core';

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
  it('five_named_buttons_arrow_keys_and_actions', () => {
    const onAction = vi.fn();
    render(<Crown id="c" layout={CROSS_LAYOUT} onAction={onAction} badge={2} autoFocus />);
    const bar = screen.getByRole('toolbar', { name: 'Actions d’Ifa' });
    const buttons = within(bar).getAllByRole('button');
    expect(buttons.map((b) => b.getAttribute('aria-label'))).toEqual(['Parler', 'Aujourd’hui (2)', 'Réglages', 'Mémoire', 'Enregistrer la réunion']);
    // Opened from the keyboard: the first button has the focus, the arrows go round.
    expect(document.activeElement).toBe(buttons[0]);
    fireEvent.keyDown(buttons[0]!, { key: 'ArrowLeft' });
    expect(document.activeElement).toBe(buttons[4]);
    fireEvent.keyDown(buttons[4]!, { key: 'ArrowRight' });
    expect(document.activeElement).toBe(buttons[0]);
    fireEvent.click(buttons[2]!);
    expect(onAction).toHaveBeenCalledWith('settings');
    fireEvent.click(buttons[4]!);
    expect(onAction).toHaveBeenCalledWith('record');
  });

  it('record_becomes_stop_while_a_meeting_records', () => {
    render(<Crown id="c" layout={CROSS_LAYOUT} onAction={() => undefined} recording />);
    expect(screen.getByRole('button', { name: 'Arrêter l’enregistrement de la réunion' })).toBeTruthy();
    expect(screen.getByText('Arrêter')).toBeTruthy();
  });
});

describe('StatePreview', () => {
  it('plays_each_state_here_only_with_its_caption', () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    const calls = vi.mocked(invoke).mock.calls.length;
    const { container } = render(<StatePreview eyes="soft" rest="breathe" />);
    const group = screen.getByRole('radiogroup', { name: 'Aperçu des états' });
    const chips = within(group).getAllByRole('radio');
    expect(chips.map((c) => c.textContent)).toEqual(['Au repos', 'Écoute', 'Parle', 'Réfléchit', 'Agit', 'Consulte la mémoire', 'Content', 'Hors ligne', 'Erreur']);
    const orb = () => container.querySelector('.orb')!.getAttribute('data-orb-state');
    // It starts at rest: nothing animates until the owner picks a state.
    expect(orb()).toBe('sleeping');
    fireEvent.click(chips[4]!);
    expect(orb()).toBe('acting');
    expect(container.querySelector('.state-caption')!.textContent).toMatch(/^Rouge/);
    // Arrows walk the states; « Content » shows the rest look with happy eyes.
    fireEvent.keyDown(chips[4]!, { key: 'ArrowRight' });
    fireEvent.keyDown(chips[5]!, { key: 'ArrowRight' });
    expect(chips[6]!.getAttribute('aria-checked')).toBe('true');
    expect(document.activeElement).toBe(chips[6]);
    expect(orb()).toBe('sleeping');
    // A preview only: nothing reaches the core (no orb state, no voice, no action).
    expect(vi.mocked(invoke).mock.calls.slice(calls).filter(([cmd]) => cmd !== 'a11y_prefs')).toEqual([]);
  });

  it('a_chosen_state_settles_back_at_rest', () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
      const { container } = render(<StatePreview eyes="soft" rest="still" />);
      fireEvent.click(screen.getByRole('radio', { name: 'Parle' }));
      expect(container.querySelector('.orb')!.getAttribute('data-orb-state')).toBe('speaking');
      act(() => void vi.advanceTimersByTime(SETTLE_MS));
      expect(container.querySelector('.orb')!.getAttribute('data-orb-state')).toBe('sleeping');
      expect(screen.getByRole('radio', { name: 'Au repos' }).getAttribute('aria-checked')).toBe('true');
    } finally {
      vi.useRealTimers();
    }
  });
});

