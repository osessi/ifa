// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import fr from '../i18n/fr.json';

// Every call to the core is recorded: the tour must make none (no model, no key, no tool, no write).
const invoked: string[] = [];
let reduceMotion = false;
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string) => {
    invoked.push(cmd);
    return cmd === 'a11y_prefs' ? { reduceMotion, increaseContrast: false, reduceTransparency: false, accent: null } : null;
  }),
}));
// The graph draws on a canvas, which jsdom lacks: a stand-in that asks the core it was given for a page.
const graphAnswers: unknown[] = [];
vi.mock('../graph/hud/GraphView', () => ({
  GraphView: ({ invoke }: { invoke: (cmd: string, args?: unknown) => Promise<unknown> }) => {
    void invoke('memory_graph', { params: { limit: 10 } }).then((r) => graphAnswers.push(r));
    return <div role="img" aria-label="graph" />;
  },
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({ listen: vi.fn(async () => () => undefined) }),
}));

vi.stubGlobal(
  'ResizeObserver',
  class {
    observe() {}
    disconnect() {}
  },
);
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
  graphAnswers.length = 0;
  reduceMotion = false;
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
    const scenes = ['orb', 'ask', 'notification', 'dictation', 'meeting', 'web', 'youtube', 'drop', 'files', 'zone', 'call', 'memory', 'legba', 'vitals'] as const;
    for (const f of scenes) expect(ids).toContain(f);
    expect(new Set(ids).size).toBe(ids.length);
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
    // The memory step's graph got its pages from the synthetic memory, not from the core.
    expect(graphAnswers.length).toBeGreaterThan(0);
    expect((graphAnswers[0] as { nodes: unknown[] }).nodes.length).toBeGreaterThan(0);
  });

  it('demo_reduced_motion_steps_only_on_click_or_arrows', async () => {
    reduceMotion = true;
    vi.useFakeTimers();
    render(<DemoTour onExit={() => undefined} />);
    await act(async () => undefined);
    const title = () => screen.getByRole('heading', { level: 2 }).textContent;
    await act(async () => void vi.advanceTimersByTime(60_000));
    expect(title()).toBe(SCRIPT[0]!.title);
    expect(document.querySelector('.demo-foot')!.textContent).toContain(t.manual);
    expect(screen.queryByRole('button', { name: t.pause })).toBeNull();
    const dialog = document.querySelector('dialog.demo-tour')!;
    fireEvent.keyDown(dialog, { key: 'ArrowRight' });
    expect(title()).toBe(SCRIPT[1]!.title);
    fireEvent.keyDown(dialog, { key: 'ArrowLeft' });
    expect(title()).toBe(SCRIPT[0]!.title);
    fireEvent.click(screen.getByRole('button', { name: t.next }));
    expect(title()).toBe(SCRIPT[1]!.title);
    expect(sentByTour()).toEqual([]);
  });

  it('demo_controls_that_reach_the_core_are_inert', () => {
    render(<DemoTour onExit={() => undefined} />);
    const next = screen.getByRole('button', { name: t.next });
    const reach = (title: string) => {
      while (screen.getByRole('heading', { level: 2 }).textContent !== title) fireEvent.click(next);
    };
    // The call card's and Legba's buttons sit in inert frames: no click or focus reaches them in the webview.
    for (const [title, frame] of [
      [t.beats.call.title, '.demo-band'],
      [t.beats.memory.title, '.demo-graph'],
      [t.beats.legba.title, '.demo-legba'],
    ] as const) {
      reach(title);
      const el = document.querySelector(frame)!;
      expect(el.hasAttribute('inert'), frame).toBe(true);
    }
    expect(document.querySelectorAll('.demo-legba button').length).toBeGreaterThan(0);
    // Everything else the tour draws is plain text: no field or button outside its own controls.
    expect(document.querySelectorAll('.demo-text button, .demo-text input').length).toBe(document.querySelectorAll('.demo-legba button').length);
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
