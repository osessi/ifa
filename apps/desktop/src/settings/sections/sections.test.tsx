// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';

// Fake core: records every command with its arguments; no window, no network.
const calls: { cmd: string; args?: Record<string, unknown> }[] = [];
let answers: Record<string, unknown> = {};
const settings: Record<string, unknown> = {};
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
    calls.push({ cmd, args });
    if (cmd === 'settings_get') return settings[args!.key as string] ?? null;
    return answers[cmd] ?? null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({ listen: vi.fn(async () => () => undefined) }),
}));

const { General } = await import('./General');
const { Triggers } = await import('./Triggers');
const { Voice } = await import('./Voice');

const sent = (cmd: string) => calls.filter((c) => c.cmd === cmd).map((c) => c.args);
const wrote = (key: string) => sent('settings_set').filter((a) => a?.key === key).map((a) => a?.value);

beforeEach(() => {
  calls.length = 0;
  for (const k of Object.keys(settings)) delete settings[k];
  answers = {
    voice_status: { state: 'idle', enrolled: true, mic: 'authorized', enrolling: false },
    voice_list_voices: [],
  };
  delete document.documentElement.dataset.theme;
  delete document.documentElement.dataset.accent;
});
afterEach(cleanup);

describe('settings content I', () => {
  it('moved_settings_keep_their_keys', async () => {
    const { unmount } = render(<General />);
    fireEvent.click(await screen.findByRole('radio', { name: 'Sombre' }));
    await waitFor(() => expect(wrote('ui.theme')).toEqual(['dark']));
    expect(document.documentElement.dataset.theme).toBe('dark');

    const profile = within(document.getElementById('general.profile')!).getByRole('combobox');
    fireEvent.change(profile, { target: { value: 'ultralight' } });
    await waitFor(() => expect(wrote('resources.profile')).toEqual(['ultralight']));
    unmount();

    render(<Triggers />);
    const row = document.getElementById('triggers.text_shortcut')!;
    const record = within(row).getByRole('button');
    fireEvent.click(record);
    fireEvent.keyDown(record, { key: 'k', code: 'KeyK', metaKey: true, shiftKey: true });
    await waitFor(() => expect(sent('agent_shortcut_set')).toEqual([{ shortcut: 'CommandOrControl+Shift+K' }]));
    // The reserved key is never written directly.
    expect(wrote('agent.text_shortcut')).toEqual([]);

    const ptt = within(document.getElementById('triggers.push_to_talk')!).getByRole('button');
    fireEvent.click(ptt);
    fireEvent.keyDown(ptt, { key: 'p', code: 'KeyP', altKey: true });
    await waitFor(() => expect(sent('voice_set_ptt_shortcut')).toEqual([{ shortcut: 'Alt+P' }]));
  });

  it('orb look settings are saved and the accent applies here at once', async () => {
    render(<General />);
    fireEvent.click(await screen.findByRole('radio', { name: 'Pilules' }));
    await waitFor(() => expect(wrote('orb.eyes')).toEqual(['pills']));
    fireEvent.click(screen.getByRole('radio', { name: 'Immobile' }));
    await waitFor(() => expect(wrote('orb.rest')).toEqual(['still']));
    fireEvent.click(screen.getByRole('radio', { name: 'Latérite' }));
    await waitFor(() => expect(wrote('ui.accent')).toEqual(['laterite']));
    expect(document.documentElement.dataset.accent).toBe('laterite');
    // Arrow keys move the choice, as in any radio group.
    const accents = screen.getByRole('radiogroup', { name: 'Couleur d’accentuation' });
    fireEvent.keyDown(within(accents).getByRole('radio', { name: 'Latérite' }), { key: 'ArrowRight' });
    await waitFor(() => expect(wrote('ui.accent')).toEqual(['laterite', 'indigo']));
  });

  it('first name is validated and saved under user.first_name', async () => {
    render(<General />);
    const field = within(document.getElementById('general.first_name')!).getByRole('textbox');
    fireEvent.change(field, { target: { value: 'Awa' } });
    fireEvent.blur(field);
    await waitFor(() => expect(wrote('user.first_name')).toEqual(['Awa']));
    fireEvent.change(field, { target: { value: 'x'.repeat(41) } });
    fireEvent.blur(field);
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect(wrote('user.first_name')).toEqual(['Awa']);
  });

  it('revoir l’assistant opens the setup window', async () => {
    render(<General />);
    fireEvent.click(screen.getByRole('button', { name: 'Revoir l’assistant' }));
    await waitFor(() => expect(sent('setup_open')).toHaveLength(1));
  });

  it('reenroll_opens_enroll_window', async () => {
    render(<Voice />);
    fireEvent.click(await screen.findByRole('button', { name: 'Réenregistrer ma voix' }));
    await waitFor(() => expect(sent('voice_open_enroll')).toHaveLength(1));
  });

  it('wake_name_read_only', () => {
    render(<Voice />);
    const row = document.getElementById('voice.wake_name')!;
    expect(row.textContent).toContain('Ifa');
    expect(row.textContent).toContain('Hé Fa');
    expect(row.textContent).toContain('Un outil pour changer de nom viendra plus tard.');
    expect(row.querySelectorAll('input, select, textarea, button')).toHaveLength(0);
  });

  it('earcons switch goes through voice_set_earcons', async () => {
    render(<Voice />);
    const sw = await screen.findByRole('switch', { name: 'Sons d’écoute' });
    expect(sw.getAttribute('aria-checked')).toBe('true');
    fireEvent.click(sw);
    await waitFor(() => expect(sent('voice_set_earcons')).toEqual([{ on: false }]));
    expect(wrote('voice.earcons')).toEqual([]);
    await waitFor(() => expect(sw.getAttribute('aria-checked')).toBe('false'));
  });

  it('micro: system settings open only on a click', async () => {
    answers.voice_status = { state: 'disabled', reason: 'micUnavailable', enrolled: false, mic: 'denied', enrolling: false };
    render(<Voice />);
    const open = await screen.findByRole('button', { name: 'Ouvrir les Réglages' });
    await act(async () => undefined);
    expect(sent('voice_open_mic_settings')).toHaveLength(0);
    fireEvent.click(open);
    await waitFor(() => expect(sent('voice_open_mic_settings')).toHaveLength(1));
  });
});
