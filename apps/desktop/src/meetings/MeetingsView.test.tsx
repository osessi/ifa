// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

// Right-to-left override, zero-width space and markup: shown as inert, cleaned plain text.
const HOSTILE = '‮<img src=x onerror=1>​exe.pdf';
const SHOWN = '<img src=x onerror=1>exe.pdf';
const now = Date.now();
const note = (over: Record<string, unknown> = {}) => ({
  id: 'a1',
  title: 'Point hebdo',
  app: null,
  startedAt: now,
  seconds: 1800,
  systemState: 'capturing',
  voices: 'ok',
  speakers: [
    { id: 'me', name: null },
    { id: 'p1', name: null },
    { id: 'ifa', name: null },
  ],
  lines: [
    { speaker: 'p1', start: 1, end: 3, text: HOSTILE },
    { speaker: 'me', start: 4, end: 6, text: 'Je prépare le devis.' },
  ],
  gaps: [],
  summary: 'Koffi envoie le devis.',
  decisions: ['Livraison mardi'],
  tasks: [
    { title: 'Préparer le devis', owner: 'Vous', due: '2026-10-28', taskId: null },
    { title: 'Relancer Awa', owner: 'Koffi', due: null, taskId: null },
  ],
  localOnly: false,
  ...over,
});
let answers: Record<string, unknown> = {};
const sent: [string, unknown][] = [];
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: unknown) => {
    sent.push([cmd, args]);
    return answers[cmd] ?? null;
  }),
}));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({ listen: vi.fn(async () => () => undefined), onFocusChanged: vi.fn(async () => () => undefined) }),
}));
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const { MeetingsView } = await import('./MeetingsView');

const calls = (cmd: string) => sent.filter(([c]) => c === cmd).map(([, a]) => a);

async function openNote(over: Record<string, unknown> = {}) {
  answers.meetings_get = { meeting: note(over) };
  render(<MeetingsView />);
  fireEvent.click(await screen.findByRole('button', { name: /Point hebdo/ }));
  await screen.findByRole('heading', { name: 'Résumé' });
}

beforeEach(() => {
  sent.length = 0;
  answers = {
    meetings_list: { items: [{ id: 'a1', title: 'Point hebdo', startedAt: now, seconds: 1800, tasks: 2 }] },
    meetings_waiting: [],
    meetings_markdown: { markdown: '# Point hebdo' },
  };
});
afterEach(cleanup);

describe('meetings window', () => {
  it('lines_render_plain', async () => {
    await openNote({ speakers: [{ id: 'p1', name: HOSTILE }] });
    const shown = await screen.findAllByText(SHOWN);
    // The line and its speaker's name (in the list and on the line).
    expect(shown.length).toBe(3);
    for (const el of shown) expect(el.tagName).toBe('BDI');
    expect(document.querySelector('img')).toBeNull();
  });

  it('rename_speaker_inline', async () => {
    await openNote();
    fireEvent.click(screen.getByRole('button', { name: 'Renommer' }));
    fireEvent.change(screen.getByRole('textbox', { name: 'Nouveau nom pour Intervenant 1' }), { target: { value: ' Paul ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Enregistrer' }));
    await waitFor(() => expect(calls('meetings_rename_speaker')).toEqual([{ params: { id: 'a1', speaker: 'p1', name: 'Paul' } }]));
    // « Vous » and « Ifa » are never renamed: one button, the other speaker's.
    expect(screen.getAllByRole('button', { name: 'Renommer' })).toHaveLength(1);
  });

  it('delete_is_destructive_confirmed', async () => {
    await openNote();
    const del = screen.getByRole('button', { name: 'Supprimer' });
    expect(del.dataset.variant).toBe('destructive');
    fireEvent.click(del);
    const dialog = await screen.findByRole('alertdialog');
    expect(calls('meetings_delete')).toEqual([]);
    expect(document.activeElement?.textContent).toBe('Annuler');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Supprimer' }));
    await waitFor(() => expect(calls('meetings_delete')).toEqual([{ params: { id: 'a1' } }]));
  });

  it('export_markdown_copies', async () => {
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    await openNote();
    fireEvent.click(screen.getByRole('button', { name: /Copier en Markdown/ }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('# Point hebdo'));
    expect(await screen.findByText('Notes copiées.')).toBeTruthy();
  });

  it('system_refused_banner_shows_settings_link', async () => {
    await openNote({ systemState: 'refused' });
    expect(screen.getByText('Le son de l’ordinateur n’a pas été enregistré.')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Réglages' }));
    expect(calls('settings_open')).toEqual([{ anchor: 'screen.permissions' }]);
  });

  it('action_items_are_added_on_click_only', async () => {
    await openNote();
    expect(calls('meetings_add_tasks')).toEqual([]);
    fireEvent.click(screen.getByRole('button', { name: /Relancer Awa/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Tout ajouter' }));
    await waitFor(() =>
      expect(calls('meetings_add_tasks')).toEqual([{ params: { id: 'a1', index: 1 } }, { params: { id: 'a1', index: 'all' } }]),
    );
  });

  it('interrupted_meeting_is_kept_or_discarded', async () => {
    answers.meetings_waiting = [{ id: 'b2', startedAt: now, seconds: 600, failed: false }];
    render(<MeetingsView />);
    fireEvent.click(await screen.findByRole('button', { name: 'Garder' }));
    await waitFor(() => expect(calls('meeting_waiting_act')).toEqual([{ id: 'b2', keep: true }]));
    fireEvent.click(screen.getByRole('button', { name: 'Supprimer' }));
    const dialog = await screen.findByRole('alertdialog');
    expect(calls('meeting_waiting_act')).toHaveLength(1);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Supprimer' }));
    await waitFor(() => expect(calls('meeting_waiting_act')).toEqual([{ id: 'b2', keep: true }, { id: 'b2', keep: false }]));
  });

  it('a click refused while Ifa acts on screen keeps the view unlocked', async () => {
    const { invoke } = await import('@tauri-apps/api/core');
    await openNote();
    vi.mocked(invoke).mockImplementationOnce(async () => Promise.reject('busy'));
    fireEvent.click(screen.getByRole('button', { name: 'Tout ajouter' }));
    expect(await screen.findByRole('status')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Déverrouiller' })).toBeNull();
    expect(screen.getByRole('heading', { name: 'Résumé' })).toBeTruthy();
  });

  it('a_locked_view_shows_nothing', async () => {
    const { invoke } = await import('@tauri-apps/api/core');
    vi.mocked(invoke).mockImplementationOnce(async () => Promise.reject('locked'));
    render(<MeetingsView />);
    expect(await screen.findByRole('button', { name: 'Déverrouiller' })).toBeTruthy();
    expect(screen.queryByText('Point hebdo')).toBeNull();
  });
});
