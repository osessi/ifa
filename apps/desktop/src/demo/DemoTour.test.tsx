// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import fr from '../i18n/fr.json';

// Every call to the core is recorded: the tour must make none (no model, no key, no tool, no write).
const invoked: string[] = [];
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string) => {
    invoked.push(cmd);
    return null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({ listen: vi.fn(async () => () => undefined) }),
}));

HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const { SCRIPT } = await import('./script');
const { DemoTour } = await import('./DemoTour');
const { About } = await import('../settings/sections/About');

const t = fr.demo;
// The only command the tour may send: the orb reads the system's accessibility preferences (reduce motion).
const READ_ONLY = new Set(['a11y_prefs']);
const sentByTour = (from = 0) => invoked.slice(from).filter((c) => !READ_ONLY.has(c));

beforeEach(() => {
  invoked.length = 0;
  localStorage.clear();
  sessionStorage.clear();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('demo mode', () => {
  it('demo_script_covers_features', () => {
    const ids = SCRIPT.map((s) => s.id);
    for (const f of ['orb', 'dictation', 'meeting', 'drop', 'zone', 'call', 'vitals'] as const) expect(ids).toContain(f);
    const meeting = Object.values(t.beats.meeting).join(' ');
    expect(meeting).toContain('Awa');
    expect(meeting).toContain('Koffi');
    expect(SCRIPT.at(-1)!.id).toBe('end');
  });

  it('demo_writes_nothing_and_reads_no_keychain', async () => {
    vi.useFakeTimers();
    render(<DemoTour onExit={() => undefined} />);
    // The whole tour on its own timings, to the last step.
    for (const beat of SCRIPT) {
      expect(screen.getByRole('heading', { level: 2 }).textContent).toBe(beat.title);
      await act(async () => void vi.advanceTimersByTime(beat.ms + 5000));
    }
    expect(screen.getByRole('heading', { level: 2 }).textContent).toBe(t.beats.end.title);
    // No other core command (keys, models, tools, settings, memory) and no browser storage.
    expect(sentByTour()).toEqual([]);
    expect(localStorage.length + sessionStorage.length).toBe(0);
    expect(document.cookie).toBe('');
  });

  it('demo_band_buttons_never_reach_the_core', () => {
    render(<DemoTour onExit={() => undefined} />);
    const next = screen.getByRole('button', { name: t.next });
    while (screen.getByRole('heading', { level: 2 }).textContent !== t.beats.call.title) fireEvent.click(next);
    // The call card's buttons sit in an inert frame: no click or focus reaches them in the webview.
    const card = document.querySelector('.demo-band')!;
    expect(card.hasAttribute('inert')).toBe(true);
    expect(card.querySelectorAll('button').length).toBeGreaterThan(0);
  });

  it('demo_exit_restores_normal_state', async () => {
    render(<About />);
    await act(async () => undefined);
    const before = invoked.length;
    const launch = screen.getByRole('button', { name: fr.settings.about.demo.launch });
    fireEvent.click(launch);
    const dialog = document.querySelector('dialog.demo-tour') as HTMLDialogElement;
    expect(dialog.open).toBe(true);
    expect(screen.getByText(t.badge)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: t.next }));
    // Escape (the dialog's cancel) leaves the tour; the « À propos » page is as it was.
    fireEvent(dialog, new Event('cancel', { cancelable: true }));
    expect(document.querySelector('dialog.demo-tour')).toBeNull();
    expect(document.activeElement).toBe(launch);
    expect(sentByTour(before)).toEqual([]);
    expect(localStorage.length + sessionStorage.length).toBe(0);
  });
});
