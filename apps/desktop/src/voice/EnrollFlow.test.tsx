// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, configure, fireEvent, render, screen, waitFor } from '@testing-library/react';
import fr from '../i18n/fr.json';
import type { EnrollEvent } from './enrollSteps';

const t = fr.voice.enroll;

// Generous timeouts: the suite runs beside others on a busy machine.
configure({ asyncUtilTimeout: 4000 });

// Fake core: no microphone, no window; enrollment events are pushed by the test.
const calls: string[] = [];
const windowListeners = new Map<string, (e: { payload: unknown }) => void>();
let reduceMotion = false;
const answers: Record<string, unknown> = {
  setup_state: { step: 'voice', completed: false, voiceSkipped: false },
  voice_status: { enrolled: false, mic: 'notDetermined' },
  voice_pack_status: { files: [], missingBytes: 0, freeBytes: 1e10, downloading: false },
  screen_permissions: { screenRecording: 'denied', accessibility: 'denied' },
};
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string) => {
    calls.push(cmd);
    if (cmd === 'settings_get') return 'local';
    if (cmd === 'a11y_prefs') return { reduceMotion, increaseContrast: false, reduceTransparency: false };
    return answers[cmd] ?? null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({
    listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
      windowListeners.set(name, cb);
      return () => windowListeners.get(name) === cb && windowListeners.delete(name);
    }),
  }),
}));
vi.mock('../orb/Orb', () => ({ Orb: () => null }));

const { EnrollFlow, READ_TEXT_MS } = await import('./EnrollFlow');
const { Enroll } = await import('./Enroll');
const { SetupView } = await import('../setup/SetupView');

const send = (e: EnrollEvent) => act(async () => windowListeners.get('voice-enroll')?.({ payload: e }));
const take = (index: number): EnrollEvent => ({ kind: 'wakeTake', index, total: 5, retry: false });
const heard = (index: number, ok: boolean): EnrollEvent => ({ kind: 'wakeHeard', index, heard: ok });

async function atWake() {
  render(<EnrollFlow onDone={() => undefined} />);
  await waitFor(() => expect(windowListeners.has('voice-enroll')).toBe(true));
  // useA11y reads the core once before it settles.
  await act(async () => undefined);
  await send(take(0));
}

beforeEach(() => {
  calls.length = 0;
  windowListeners.clear();
  reduceMotion = false;
});
afterEach(cleanup);

describe('enrollment flow', () => {
  it('reading_can_end_early_with_enough_speech_and_asks_to_keep_talking', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      answers.voice_enroll_done_reading = { ok: false, missingSec: 6 };
      render(<EnrollFlow onDone={() => undefined} />);
      fireEvent.click(screen.getByRole('button', { name: t.start }));
      const done = await screen.findByRole('button', { name: t.doneReading });
      expect(screen.queryByRole('status')).toBeNull();
      // Text read, bar not full: keep talking.
      await act(async () => void vi.advanceTimersByTime(READ_TEXT_MS + 10));
      // textContent: the matcher would fold the narrow no-break spaces.
      expect(screen.getByRole('status').textContent).toBe(t.keepTalking);
      // « J'ai fini » too early: how much more, in seconds.
      fireEvent.click(done);
      await waitFor(() => expect(screen.getByRole('status').textContent).toBe(t.needMore.replace('{seconds}', '6')));
      expect(calls).toContain('voice_enroll_done_reading');
    } finally {
      delete answers.voice_enroll_done_reading;
      vi.useRealTimers();
    }
  });

  it('enroll_flow_shared_by_window_and_setup', async () => {
    const { container: win } = render(<Enroll />);
    expect(win.querySelector('.enroll-flow')).not.toBeNull();
    cleanup();
    const { container: setup } = render(<SetupView />);
    await screen.findByRole('heading', { name: fr.setup.voice.title });
    expect(setup.querySelector('.enroll-flow')).not.toBeNull();
    expect(calls).not.toContain('voice_enroll_start');
  });

  it('start_waits_for_voice_pack', async () => {
    const { rerender } = render(<EnrollFlow onDone={() => undefined} pack={{ ready: false, running: true, pct: 0.4 }} />);
    const start = screen.getByRole('button', { name: t.start }) as HTMLButtonElement;
    expect(start.disabled).toBe(true);
    screen.getByText(t.preparing.replace('{pct}', '40'));
    fireEvent.click(start);
    expect(calls).not.toContain('voice_enroll_start');
    rerender(<EnrollFlow onDone={() => undefined} pack={{ ready: true, running: false, pct: null }} />);
    expect(start.disabled).toBe(false);
    fireEvent.click(start);
    await waitFor(() => expect(calls).toContain('voice_enroll_start'));
  });

  it('preparing_only_while_a_download_runs', () => {
    render(<EnrollFlow onDone={() => undefined} pack={{ ready: false, running: false, pct: null }} />);
    screen.getByText(t.notDownloaded);
    expect(screen.queryByRole('progressbar')).toBeNull();
    expect((screen.getByRole('button', { name: t.start }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('cancelled_when_left_mid_way', async () => {
    const { unmount } = render(<EnrollFlow onDone={() => undefined} />);
    fireEvent.click(screen.getByRole('button', { name: t.start }));
    await waitFor(() => expect(calls).toContain('voice_enroll_start'));
    unmount();
    expect(calls).toContain('voice_enroll_cancel');
  });

  it('ring_fill_animates_unless_reduced', async () => {
    await atWake();
    await send(heard(0, true));
    expect(document.querySelectorAll('.wake-arc.filled')).toHaveLength(1);
    expect(document.querySelectorAll('.wake-arc.filled.animate')).toHaveLength(1);
    cleanup();
    reduceMotion = true;
    await atWake();
    await send(heard(0, true));
    expect(document.querySelectorAll('.wake-arc.filled')).toHaveLength(1);
    expect(document.querySelectorAll('.wake-arc.animate')).toHaveLength(0);
  });

  it('miss_announced_in_text_when_reduced', async () => {
    await atWake();
    await send(heard(0, false));
    expect(document.querySelector('.enroll-warn')).toBeNull();
    cleanup();
    reduceMotion = true;
    await atWake();
    await send(heard(0, false));
    expect(document.querySelector('.enroll-warn')?.textContent).toBe(t.wakeMissed);
  });

  it('live_region_announces_takes', async () => {
    await atWake();
    const live = document.querySelector('[aria-live="polite"]')!;
    expect(live.textContent).toBe('');
    await send(heard(0, true));
    expect(live.textContent).toBe(t.wakeHeardTake.replace('{n}', '1').replace('{total}', '5'));
    await send(take(1));
    await send(heard(1, false));
    expect(live.textContent).toBe(t.wakeMissed);
    screen.getByRole('img', { name: t.wakeRingLabel.replace('{n}', '1').replace('{total}', '5') });
  });

  it('success_joins_the_ring_and_calls_on_done_once', async () => {
    const onDone = vi.fn();
    render(<EnrollFlow onDone={onDone} />);
    await waitFor(() => expect(windowListeners.has('voice-enroll')).toBe(true));
    await send({ kind: 'captured' });
    await screen.findByText(t.itsYou);
    expect(document.querySelector('.wake-full')).not.toBeNull();
    expect(document.querySelector('.wake-check')).not.toBeNull();
    expect(onDone).toHaveBeenCalledTimes(1);
  });
});
