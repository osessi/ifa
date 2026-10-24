// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import fr from '../i18n/fr.json';

// Fake core: records commands, answers from `answers`; events are pushed by the test. No network.
const calls: string[] = [];
let answers: Record<string, unknown> = {};
let push: ((payload: unknown) => void) | null = null;
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string) => {
    calls.push(cmd);
    return answers[cmd] ?? null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
    if (name === 'updates-state') push = (payload) => cb({ payload });
    return () => undefined;
  }),
}));

const { UpdateRow, parseUpdateStatus, updateHint } = await import('./UpdateRow');
const { WhatsNewView } = await import('./WhatsNew');
const t = fr.settings.about.updates;

beforeEach(() => {
  calls.length = 0;
  answers = {};
  push = null;
});
afterEach(cleanup);

const button = (name: string) => screen.getByRole('button', { name });
// Testing Library folds every space (French narrow no-break spaces included) into one.
const text = (s: string) => screen.getByText(s.replace(/\s+/g, ' '));

describe('updates in « À propos »', () => {
  it('off: says so and offers no check', async () => {
    answers.updates_status = { phase: 'off', lastCheck: null };
    render(<UpdateRow />);
    expect(await screen.findByText(t.off.replace(/\s+/g, ' '))).toBeTruthy();
    expect((button(t.check) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(button(t.check));
    expect(calls).toEqual(['updates_status']);
  });

  it('install_only_on_click: a found version waits for the owner', async () => {
    answers.updates_status = { phase: 'idle', lastCheck: null };
    answers.updates_check = { phase: 'available', version: '0.2.0', lastCheck: 1 };
    render(<UpdateRow />);
    fireEvent.click(await screen.findByRole('button', { name: t.check }));
    const install = await screen.findByRole('button', { name: t.install });
    expect(calls).toEqual(['updates_status', 'updates_check']);
    expect(text(t.available.replace('{version}', '0.2.0'))).toBeTruthy();
    fireEvent.click(install);
    expect(calls).toContain('updates_install');
  });

  it('follows the core: progress, then the signature error', async () => {
    answers.updates_status = { phase: 'available', version: '0.2.0', lastCheck: 1 };
    render(<UpdateRow />);
    await screen.findByRole('button', { name: t.install });
    act(() => push!({ phase: 'installing', version: '0.2.0', percent: 42, lastCheck: 1 }));
    expect((button(t.installing) as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByText(/42/)).toBeTruthy();
    act(() => push!({ phase: 'failed', error: 'signature', lastCheck: 1 }));
    expect(text(t.failed.signature)).toBeTruthy();
    // After a failure the owner may look again; nothing installs by itself.
    expect(button(t.check)).toBeTruthy();
    expect(calls.filter((c) => c === 'updates_install')).toEqual([]);
  });

  it('reads only well-formed statuses', () => {
    expect(parseUpdateStatus(null)).toBeNull();
    expect(parseUpdateStatus({ phase: 'hacked' })).toBeNull();
    expect(parseUpdateStatus({ phase: 'failed', error: 'weird', lastCheck: null })).toEqual({ phase: 'failed', error: 'other', lastCheck: null });
    expect(parseUpdateStatus({ phase: 'installing', version: '0.2.0', percent: 900 })).toEqual({ phase: 'installing', version: '0.2.0', percent: null, lastCheck: null });
    expect(updateHint({ phase: 'failed', error: 'offline', lastCheck: null })).toBe(t.failed.offline);
    expect(updateHint({ phase: 'upToDate', lastCheck: null })).toBe(t.upToDate);
    expect(updateHint({ phase: 'checking', lastCheck: null })).toBe(t.idle);
  });
});

describe('« Quoi de neuf »', () => {
  const list = [
    { version: '0.1.0', items: [{ icon: 'mic', title: 'Ancienne', text: 'Déjà vue.' }] },
    { version: '0.2.0', items: [{ icon: 'keyboard', title: 'Dictée', text: 'Partout.' }] },
    { version: '0.3.0', items: [{ icon: 'nope', title: 'Bande', text: 'En haut.' }] },
  ];

  it('shows the notes since the version seen, and continues', () => {
    const onContinue = vi.fn();
    render(<WhatsNewView since="0.1.0" current="0.3.0" list={list} onContinue={onContinue} />);
    expect(screen.getByRole('heading', { level: 1, name: fr.whatsNew.title })).toBeTruthy();
    expect(screen.getByText('Dictée')).toBeTruthy();
    expect(screen.getByText('Bande')).toBeTruthy();
    expect(screen.queryByText('Ancienne')).toBeNull();
    // Newest first.
    const headings = screen.getAllByRole('heading', { level: 2 }).map((h) => h.textContent);
    expect(headings).toEqual(['Ifa 0.3.0', 'Ifa 0.2.0']);
    const cont = button(fr.whatsNew.continue);
    expect(document.activeElement).toBe(cont);
    fireEvent.click(cont);
    expect(onContinue).toHaveBeenCalledOnce();
  });

  it('nothing to show: says so', () => {
    render(<WhatsNewView since="0.3.0" current="0.3.0" list={list} onContinue={() => undefined} />);
    expect(text(fr.whatsNew.empty)).toBeTruthy();
  });
});
