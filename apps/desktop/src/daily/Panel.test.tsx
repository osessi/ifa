// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

// Right-to-left override, zero-width space and markup: shown as inert, cleaned plain text.
const HOSTILE = '‮<img src=x onerror=1>​exe.pdf';
const SHOWN = '<img src=x onerror=1>exe.pdf';
const now = Date.now();
const snapshot = {
  reminders: [{ id: 'r1', title: HOSTILE, dueAt: now, state: 'ringing', late: false }],
  tasks: [{ id: 't1', title: HOSTILE, status: 'open', dueAt: null }],
  jobs: [{ id: 'j1', kind: 'other', label: HOSTILE, startedAt: now, state: 'running' }],
  actions: [{ at: now, summary: HOSTILE, status: 'ok' }],
  dnd: null,
  lastRecapId: null,
};
const answers: Record<string, unknown> = {
  panel_snapshot: snapshot,
  automations_list: { items: [{ id: 'a1', title: HOSTILE, instruction: 'x', state: 'active', schedule: { times: ['18:00'], date: '2026-10-22', repeat: null }, nextRunAt: null, lastRun: null, sends: null }] },
};

const sent: [string, unknown][] = [];
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: unknown) => {
    sent.push([cmd, args]);
    return answers[cmd] ?? null;
  }),
}));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ onFocusChanged: vi.fn(async () => () => undefined) }),
}));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({ listen: vi.fn(async () => () => undefined) }),
}));

const { DndControl, Panel } = await import('./Panel');

afterEach(cleanup);

describe('daily panel', () => {
  it('panel_titles_are_plain_text', async () => {
    const { container } = render(<Panel />);
    const shown = await screen.findAllByText(SHOWN);
    // Reminder, automation, task, job and action feed.
    expect(shown.length).toBe(5);
    for (const el of shown) {
      expect(el.tagName).toBe('BDI');
      expect(el.getAttribute('dir')).toBe('auto');
    }
    expect(container.querySelector('img')).toBeNull();
    expect(container.textContent).not.toMatch(/[‮​]/);
    // The task's remove button names the cleaned title (fr.json template).
    expect(screen.getByRole('button', { name: `Supprimer\u202f: ${SHOWN}` })).toBeTruthy();
  });

  it('dnd_pills_fill_the_active_choice_and_follow_the_keyboard', async () => {
    render(<Panel />);
    const group = await screen.findByRole('radiogroup', { name: 'Ne pas déranger' });
    const pills = within(group).getAllByRole('radio');
    expect(pills.map((p) => p.textContent)).toEqual(['Désactivé', '1 heure', 'Jusqu’à ce soir', 'Jusqu’à demain']);
    expect(pills.map((p) => p.getAttribute('aria-checked'))).toEqual(['true', 'false', 'false', 'false']);
    sent.length = 0;
    fireEvent.click(pills[1]!);
    const [cmd, args] = sent.find(([c]) => c === 'dnd_set')!;
    expect(cmd).toBe('dnd_set');
    expect((args as { until: number }).until).toBeGreaterThan(Date.now() + 3_500_000);
    // Arrows choose too (radio group), from the active pill.
    sent.length = 0;
    fireEvent.keyDown(pills[0]!, { key: 'ArrowLeft' });
    expect((sent.find(([c]) => c === 'dnd_set')![1] as { until: number }).until).toBeGreaterThan(Date.now());
  });

  it('dnd_active_pill_and_status', () => {
    const until = Date.now() + 3_600_000;
    render(<DndControl dnd={{ until, auto: null }} onSet={() => undefined} />);
    expect(screen.getByRole('radio', { name: '1 heure' }).getAttribute('aria-checked')).toBe('true');
    expect(screen.getByText(/Ne pas déranger jusqu’à/)).toBeTruthy();
  });

  it('unavailable_recap_sources_say_why_and_link_the_setting', async () => {
    const recap = {
      id: 'rc1',
      createdAt: now,
      since: now - 3_600_000,
      until: now,
      entries: [],
      spoken: '',
      sources: [
        { id: 'weather', status: 'unavailable', reason: 'no_home_city', count: 0 },
        { id: 'gmail', status: 'error', reason: 'error', count: 0 },
      ],
    };
    answers.panel_snapshot = { ...snapshot, lastRecapId: 'rc1' };
    answers.recap_get = { recap };
    try {
      render(<Panel />);
      await screen.findByText(/^Votre ville n’est pas renseignée.*la météo\.$/);
      screen.getByText(/^La lecture n’a pas abouti.*prochain récapitulatif\.$/);
      // Only the city has a setting to change.
      expect(screen.queryByRole('button', { name: 'Ouvrir le réglage pour Gmail' })).toBeNull();
      sent.length = 0;
      fireEvent.click(screen.getByRole('button', { name: 'Ouvrir le réglage pour Météo' }));
      expect(sent).toContainEqual(['settings_open', { anchor: 'daily.you' }]);
    } finally {
      answers.panel_snapshot = snapshot;
      delete answers.recap_get;
    }
  });
});
