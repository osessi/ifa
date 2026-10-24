// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { SttLibrary, SttModelEntry } from '@ifa/protocol';

// Fake core: records every command with its arguments; progress events go to `emit`.
const calls: { cmd: string; args?: Record<string, unknown> }[] = [];
let library: SttLibrary;
const handlers = new Map<string, (e: { payload: unknown }) => void>();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
    calls.push({ cmd, args });
    if (cmd === 'stt_list') return library;
    if (cmd === 'stt_choose' && args?.id === 'whisper_small') throw 'rpc error -32041: not_installed';
    return null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, h: (e: { payload: unknown }) => void) => {
    handlers.set(name, h);
    return () => handlers.delete(name);
  }),
}));
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const { TranscriptionSettings, languagesText, speedText } = await import('./TranscriptionSettings');

const model = (id: string, over: Partial<SttModelEntry> = {}): SttModelEntry => ({
  id,
  label: id,
  engine: 'sherpa',
  languages: ['fr', 'en'],
  streaming: false,
  licence: 'CC-BY-4.0',
  use: 'product',
  params: '600M',
  sizeBytes: 6e8,
  missingBytes: 6e8,
  ramMb: 1300,
  werFr: 5.3,
  werEn: 4.8,
  speed: { x: 7.5, measured: true },
  uses: ['dictation', 'meetings'],
  available: true,
  fits: true,
  live: false,
  recommended: [],
  installed: false,
  commands: false,
  download: null,
  ...over,
});
const sent = (cmd: string) => calls.filter((c) => c.cmd === cmd).map((c) => c.args);

beforeEach(() => {
  calls.length = 0;
  library = {
    models: [
      model('parakeet', { recommended: ['dictation', 'meetings'], installed: true, missingBytes: 0 }),
      model('nemotron', { streaming: true, live: true }),
      model('sensevoice', { use: 'personal', licence: 'FunASR-Model-License-1.1', languages: ['zh', 'en'] }),
      model('whisper_small', { engine: 'whisper', installed: true, missingBytes: 0, commands: true }),
      model('canary', { available: false }),
    ],
    chosen: { dictation: 'parakeet', meetings: 'parakeet' },
    freeBytes: 4e10,
  };
});
afterEach(cleanup);

describe('transcription settings', () => {
  it('reads_on_mount_only_and_shows_the_recommendation', async () => {
    render(<TranscriptionSettings />);
    await screen.findByText('nemotron');
    expect(calls.map((c) => c.cmd)).toEqual(['stt_list']);
    expect(screen.getAllByText('Recommandé').length).toBe(1);
    expect(screen.getAllByText('Texte en direct').length).toBeGreaterThan(0);
    expect(screen.getByText('Pas encore disponible sur cette plateforme')).toBeTruthy();
    const dictation = screen.getAllByRole('combobox')[0] as HTMLSelectElement;
    expect(dictation.value).toBe('parakeet');
  });

  it('personal_use_models_stay_hidden_until_asked_and_say_so_on_download', async () => {
    render(<TranscriptionSettings />);
    await screen.findByText('nemotron');
    expect(screen.queryByText('sensevoice')).toBeNull();
    fireEvent.click(screen.getByRole('switch'));
    await screen.findByText('sensevoice');
    fireEvent.click(screen.getByRole('button', { name: 'Télécharger pour un usage personnel' }));
    await waitFor(() => expect(sent('stt_download')).toEqual([{ id: 'sensevoice', acceptPersonal: true }]));
  });

  it('downloads_product_models_without_the_acknowledgement', async () => {
    render(<TranscriptionSettings />);
    await screen.findByText('nemotron');
    fireEvent.click(screen.getByRole('button', { name: /^Télécharger \(/ }));
    await waitFor(() => expect(sent('stt_download')).toEqual([{ id: 'nemotron', acceptPersonal: false }]));
  });

  it('delete_asks_first_and_the_commands_whisper_has_no_delete', async () => {
    render(<TranscriptionSettings />);
    await screen.findByText('nemotron');
    // One delete button: Parakeet's; the commands' whisper has none.
    const del = screen.getAllByRole('button', { name: 'Supprimer' });
    expect(del).toHaveLength(1);
    fireEvent.click(del[0]!);
    expect(sent('stt_delete')).toEqual([]);
    const dialog = await screen.findByRole('alertdialog');
    expect(document.activeElement?.textContent).toBe('Annuler');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Supprimer' }));
    await waitFor(() => expect(sent('stt_delete')).toEqual([{ id: 'parakeet' }]));
  });

  it('progress_events_update_the_row_and_the_end_reloads', async () => {
    render(<TranscriptionSettings />);
    await screen.findByText('nemotron');
    await act(async () => handlers.get('models-local-progress')!({ payload: { id: 'stt:nemotron', state: 'downloading', receivedBytes: 3e8, totalBytes: 6e8 } }));
    expect(screen.getByRole('button', { name: 'Annuler' })).toBeTruthy();
    await act(async () => handlers.get('models-local-progress')!({ payload: { id: 'stt:nemotron', state: 'done', receivedBytes: 6e8, totalBytes: 6e8 } }));
    expect(sent('stt_list').length).toBe(2);
    // Other downloads are not this library's.
    await act(async () => handlers.get('models-local-progress')!({ payload: { id: 'voice_pack', state: 'done', receivedBytes: 1, totalBytes: 1 } }));
    expect(sent('stt_list').length).toBe(2);
  });

  it('a_refused_choice_says_why', async () => {
    render(<TranscriptionSettings />);
    await screen.findByText('nemotron');
    fireEvent.change(screen.getAllByRole('combobox')[0]!, { target: { value: 'whisper_small' } });
    await screen.findByText('Téléchargez d’abord ce modèle.');
    expect(sent('stt_choose')).toEqual([{ usage: 'dictation', id: 'whisper_small' }]);
  });

  it('describes_speed_and_languages', () => {
    expect(speedText({ x: 7.5, measured: true })).toBe('Rapide (×7,5), mesuré sur un Mac Intel');
    expect(speedText({ x: 0.9, measured: false })).toBe('Lent (×0,9), estimation');
    expect(languagesText(['en'])).toBe('Anglais seulement');
    expect(languagesText(['fr', 'en', 'de'])).toBe('3 langues, dont le français');
    expect(languagesText(['zh', 'en'])).toBe('2 langues, sans le français');
  });
});
