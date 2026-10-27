// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';

const calls: { cmd: string; args?: Record<string, unknown> }[] = [];
const settings: Record<string, unknown> = {};
let stats: unknown = null;
let permissions: unknown = null;
const emitted: unknown[] = [];
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
    calls.push({ cmd, args });
    if (cmd === 'settings_get') return settings[args!.key as string] ?? null;
    if (cmd === 'settings_set') settings[args!.key as string] = args!.value;
    if (cmd === 'dictation_stats') return stats;
    if (cmd === 'screen_permissions') return permissions;
    return null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined), emit: vi.fn(async (_: string, p: unknown) => void emitted.push(p)) }));

const { Dictation } = await import('../settings/sections/Dictation');
const { CallSettings } = await import('../settings/sections/Notifications');
const { SETTINGS_INDEX } = await import('../settings/searchIndex');

const wrote = (key: string) => calls.filter((c) => c.cmd === 'settings_set' && c.args?.key === key).map((c) => c.args?.value as Record<string, unknown>);

beforeEach(() => {
  calls.length = 0;
  emitted.length = 0;
  permissions = null;
  for (const k of Object.keys(settings)) delete settings[k];
  stats = { words: 1250, dictations: 40, wordsPerMinute: 132, minutesSaved: 75, streak: 4, todayWords: 90, topApps: [['com.apple.mail', 800]] };
});
afterEach(cleanup);

describe('dictation settings', () => {
  it('missing_accessibility_is_shown_with_its_settings_pane', async () => {
    permissions = { accessibility: 'denied', screenRecording: 'granted' };
    settings['dictation.config'] = { enabled: true };
    render(<Dictation />);
    const open = await screen.findByRole('button', { name: 'Ouvrir Réglages Système' });
    screen.getByText('Autorisation Accessibilité manquante');
    // Nothing is opened, nor asked, before the owner's click.
    expect(calls.map((c) => c.cmd)).not.toContain('screen_open_settings');
    fireEvent.click(open);
    await waitFor(() => expect(calls.find((c) => c.cmd === 'screen_open_settings')?.args).toEqual({ p: 'accessibility' }));
    expect(calls.map((c) => c.cmd)).not.toContain('screen_request_permission');
  });

  it('granted_accessibility_shows_no_warning', async () => {
    permissions = { accessibility: 'granted', screenRecording: 'granted' };
    settings['dictation.config'] = { enabled: true };
    render(<Dictation />);
    await screen.findByText('Dictée partout');
    await waitFor(() => expect(calls.map((c) => c.cmd)).toContain('screen_permissions'));
    expect(screen.queryByText('Autorisation Accessibilité manquante')).toBeNull();
  });

  it('every_dictation_setting_has_anchor', async () => {
    render(<Dictation />);
    await screen.findByText('Dictée partout');
    for (const e of SETTINGS_INDEX.filter((x) => x.section === 'dictation')) expect(document.getElementById(e.id), e.id).not.toBeNull();
  });

  it('stats_render_without_text', async () => {
    render(<Dictation />);
    await waitFor(() => expect(document.querySelector('#dictation\\.stats .dict-tiles')).not.toBeNull());
    const group = document.getElementById('dictation.stats')!;
    expect(within(group).getByText('132')).toBeTruthy();
    expect(within(group).getByText('1 h 15')).toBeTruthy();
    expect(within(group).getByText('com.apple.mail')).toBeTruthy();
    stats = { words: 0, dictations: 0, wordsPerMinute: 0, minutesSaved: 0, streak: 0, todayWords: 0, topApps: [] };
    cleanup();
    render(<Dictation />);
    expect(await screen.findByText('Aucune dictée pour l’instant.')).toBeTruthy();
  });

  it('model_download_only_on_click', async () => {
    render(<Dictation />);
    await screen.findByText('Dictée partout');
    await waitFor(() => expect(calls.some((c) => c.cmd === 'dictation_stats')).toBe(true));
    expect(new Set(calls.map((c) => c.cmd))).toEqual(new Set(['settings_get', 'dictation_stats', 'screen_permissions']));
    fireEvent.click(screen.getByRole('button', { name: 'Ouvrir Transcription' }));
    expect(emitted).toEqual([{ section: 'transcription' }]);
    expect(calls.some((c) => /download/.test(c.cmd))).toBe(false);
  });

  it('edits_save_the_whole_config', async () => {
    render(<Dictation />);
    const word = await screen.findByRole('textbox', { name: 'Nouveau mot' });
    fireEvent.change(word, { target: { value: 'Kpodo' } });
    fireEvent.click(within(document.getElementById('dictation.dictionary')!).getByRole('button', { name: 'Ajouter' }));
    await waitFor(() => expect(wrote('dictation.config').at(-1)).toMatchObject({ rules: { words: ['Kpodo'] } }));
    // A duplicate is refused, nothing written.
    fireEvent.change(word, { target: { value: 'kpodo' } });
    fireEvent.click(within(document.getElementById('dictation.dictionary')!).getByRole('button', { name: 'Ajouter' }));
    expect(await screen.findByText('Existe déjà.')).toBeTruthy();
    expect(wrote('dictation.config')).toHaveLength(1);
    // The key recorder takes a right-hand modifier.
    const record = within(document.getElementById('dictation.key')!).getByRole('button', { name: 'Enregistrer' });
    fireEvent.click(record);
    fireEvent.keyDown(record, { key: 'Alt', code: 'AltRight' });
    await waitFor(() => expect(wrote('dictation.config').at(-1)).toMatchObject({ key: 'right_option', rules: { words: ['Kpodo'] } }));
    // Translation shows its language.
    expect(document.getElementById('dictation.target_lang')).toBeNull();
    fireEvent.click(screen.getByRole('radio', { name: 'Traduire' }));
    await waitFor(() => expect(document.getElementById('dictation.target_lang')).not.toBeNull());
    expect(wrote('dictation.config').at(-1)).toMatchObject({ mode: 'translate', targetLang: 'en' });
  });

  it('ai_is_local_until_privacy_allows_it_online', async () => {
    render(<Dictation />);
    expect(await screen.findByText(/seul le modèle local lit vos dictées/)).toBeTruthy();
    cleanup();
    settings['privacy.sources'] = { dictation: 'online' };
    render(<Dictation />);
    expect(await screen.findByText(/peuvent partir vers le modèle choisi/)).toBeTruthy();
  });
});

describe('call settings', () => {
  it('switches_write_their_keys', async () => {
    render(<CallSettings />);
    const announce = await waitFor(() => within(document.getElementById('notifications.calls_announce')!).getByRole('switch'));
    expect(announce.getAttribute('aria-checked')).toBe('true');
    const answer = within(document.getElementById('notifications.calls_answer')!).getByRole('switch');
    fireEvent.click(answer);
    await waitFor(() => expect(wrote('calls.answer')).toEqual([false]));
    fireEvent.click(announce);
    await waitFor(() => expect(wrote('calls.announce')).toEqual([false]));
    await waitFor(() => expect(within(document.getElementById('notifications.calls_answer')!).getByRole('switch').hasAttribute('disabled')).toBe(true));
  });
});
