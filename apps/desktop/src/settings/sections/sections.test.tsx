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

// jsdom has no modal dialogs yet: the smallest stand-in for what ConfirmDialog uses.
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const { General } = await import('./General');
const { Privacy } = await import('./Privacy');
const { Screen } = await import('./Screen');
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

describe('settings content II', () => {
  it('destructive_rows_use_confirm_dialog', async () => {
    answers.credentials_list = [{ host: 'banque.fr', account: 'awa' }];
    answers.denied_sites_get = ['banque.fr', 'impots.gouv.fr'];
    answers.denied_sites_set = ['impots.gouv.fr'];
    render(<Screen />);

    // A credential: the dialog opens, « Annuler » has the focus, Enter on « Retirer » does nothing.
    const creds = document.getElementById('screen.credentials')!;
    fireEvent.click(await within(creds).findByRole('button', { name: 'Retirer' }));
    let dialog = screen.getByRole('alertdialog');
    expect(document.activeElement).toBe(within(dialog).getByRole('button', { name: 'Annuler' }));
    const confirm = within(dialog).getByRole('button', { name: 'Retirer' });
    expect(fireEvent.keyDown(confirm, { key: 'Enter' })).toBe(false);
    expect(sent('credential_delete')).toEqual([]);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Annuler' }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(sent('credential_delete')).toEqual([]);
    fireEvent.click(within(creds).getByRole('button', { name: 'Retirer' }));
    fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Retirer' }));
    await waitFor(() => expect(sent('credential_delete')).toEqual([{ host: 'banque.fr', account: 'awa' }]));

    // A denied site: same dialog, then the list is saved without it.
    const sites = document.getElementById('screen.sites')!;
    fireEvent.click(within(sites).getAllByRole('button', { name: 'Retirer' })[0]!);
    dialog = screen.getByRole('alertdialog');
    expect(document.activeElement).toBe(within(dialog).getByRole('button', { name: 'Annuler' }));
    expect(sent('denied_sites_set')).toEqual([]);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Retirer' }));
    await waitFor(() => expect(sent('denied_sites_set')).toEqual([{ hosts: ['impots.gouv.fr'] }]));
  });

  it('denied_apps_removal_asks_first', async () => {
    answers.denied_apps_get = ['com.exemple.banque', 'Notes\u202E'];
    answers.denied_apps_set = ['Notes'];
    render(<Privacy />);
    const apps = document.getElementById('privacy.denied_apps')!;
    // Labels are cleaned plain text; anchors are by position, never colliding.
    expect(await within(apps).findByText('Notes')).toBeTruthy();
    expect(document.getElementById('privacy.denied_app_1')).toBeTruthy();
    fireEvent.click(within(apps).getAllByRole('button', { name: 'Retirer' })[0]!);
    const dialog = screen.getByRole('alertdialog', { name: 'Retirer com.exemple.banque\u202f?' });
    expect(document.activeElement).toBe(within(dialog).getByRole('button', { name: 'Annuler' }));
    expect(fireEvent.keyDown(within(dialog).getByRole('button', { name: 'Retirer' }), { key: 'Enter' })).toBe(false);
    expect(sent('denied_apps_set')).toEqual([]);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Retirer' }));
    await waitFor(() => expect(sent('denied_apps_set')).toEqual([{ entries: ['Notes\u202E'] }]));
  });

  it('sensitive_sources_three_way', async () => {
    render(<Privacy />);
    const row = await screen.findByRole('group', { name: /WhatsApp/ });
    const options = within(row).getAllByRole('button');
    expect(options.map((b) => b.textContent)).toEqual(['Modèle en ligne', 'Modèle local', 'Refuser']);
    const current = options.find((b) => b.getAttribute('aria-pressed') === 'true')!;
    const other = options.find((b) => b !== current && b.textContent === 'Refuser') ?? options.find((b) => b !== current)!;
    const policy = { 'Modèle en ligne': 'online', 'Modèle local': 'local', Refuser: 'refuse' }[other.textContent!];
    fireEvent.click(other);
    await waitFor(() => expect(wrote('privacy.sources')).toHaveLength(1));
    expect(wrote('privacy.sources')[0]).toMatchObject({ whatsapp: policy });
  });

  it('privacy: Legba journal, memory lock and the promise', async () => {
    render(<Privacy />);
    fireEvent.click(screen.getByRole('button', { name: 'Ouvrir le journal' }));
    await waitFor(() => expect(sent('memory_open')).toEqual([{ tab: 'legba' }]));
    const lock = await screen.findByRole('switch', { name: 'Verrouiller la vue mémoire' });
    // Opening the section never asks Touch ID: only a click on the switch does.
    expect(sent('memory_lock_set')).toEqual([]);
    fireEvent.click(lock);
    await waitFor(() => expect(sent('memory_lock_set')).toEqual([{ required: false }]));
    expect(document.body.textContent).toContain('Aucune télémétrie.');
  });

  // STEP 9: `module_strings_render_plain` (a module description `"\u202E<img src=x onerror=1>"` renders
  // as text only, without U+202E) and the module removal dialog join here with step 9's Bô panels.
  // PlainText itself is covered by `plain_text_strips_bidi_and_markup` (ui.test.tsx).
  it.todo('module_strings_render_plain (step 9 merge)');
});
