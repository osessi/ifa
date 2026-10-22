// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react';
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

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async (cmd: string) => answers[cmd] ?? null) }));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ onFocusChanged: vi.fn(async () => () => undefined) }),
}));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({ listen: vi.fn(async () => () => undefined) }),
}));

const { Panel } = await import('./Panel');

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
});
