// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';

// Fake core: answers every command with an empty but valid value; no window, no network.
const calls: string[] = [];
const listeners = new Map<string, (e: { payload: unknown }) => void>();
const answers: Record<string, unknown> = {
  models_catalog: { entries: [], presets: {} },
  provider_keys_status: {},
  custom_provider_keys_status: {},
  custom_providers_get: [],
  usage_summary: { rows: [] },
  models_local_library: { models: [], dir: '' },
  memory_stats: {
    episodes: 0,
    facts: 0,
    entities: 0,
    summaries: 0,
    pendingExtraction: 0,
    waitingLocal: 0,
    dbBytes: 0,
    storageHistory: [],
    embeddingState: 'ready',
    embeddingMode: 'hybrid',
  },
  activity_filter_get: { filter: { neverBundleIds: [], neverTitlePatterns: [] }, floor: { neverBundleIds: [], neverTitlePatterns: [] } },
  voice_list_voices: [],
  denied_apps_get: [],
  denied_sites_get: [],
  credentials_list: [],
  screen_permissions: { screenRecording: 'granted', accessibility: 'granted' },
  calendar_status: 'not_determined',
};
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string) => {
    calls.push(cmd);
    return answers[cmd] ?? null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
    listeners.set(name, cb);
    return () => listeners.delete(name);
  }),
}));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ onFocusChanged: vi.fn(async () => () => undefined) }),
}));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({ listen: vi.fn(async () => () => undefined) }),
}));

const { SectionContent, SettingsShell } = await import('./SettingsShell');
const { SECTIONS } = await import('./sections');
const { SETTINGS_INDEX } = await import('./searchIndex');

beforeEach(() => {
  calls.length = 0;
  listeners.clear();
});
afterEach(cleanup);

describe('settings shell', () => {
  it('every_index_entry_has_anchor', async () => {
    for (const s of SECTIONS) {
      const { unmount } = render(<SectionContent section={s.id} />);
      for (const e of SETTINGS_INDEX.filter((x) => x.section === s.id)) {
        await waitFor(() => expect(document.getElementById(e.id), e.id).not.toBeNull());
      }
      unmount();
    }
  });

  it('no section asks for a permission on mount', async () => {
    for (const s of SECTIONS) {
      const { unmount } = render(<SectionContent section={s.id} />);
      await act(async () => undefined);
      unmount();
    }
    // Allowlist: opening a section only reads; anything that can prompt runs on a click.
    const readOnly = /^(settings_get|\w+_status|\w+_get|\w+_list\w*|models_catalog|models_local_library|memory_stats|dictation_stats|usage_summary|screen_permissions|voice_list_voices|a11y_prefs|taps_hardware)$/;
    expect(calls.length).toBeGreaterThan(0);
    expect(calls.filter((c) => !readOnly.test(c))).toEqual([]);
  });

  it('sidebar_arrow_keys', () => {
    render(<SettingsShell />);
    const list = screen.getByRole('tablist');
    expect(list.getAttribute('aria-orientation')).toBe('vertical');
    const general = screen.getByRole('tab', { name: 'Général' });
    expect(general.getAttribute('aria-selected')).toBe('true');
    expect(screen.getByRole('tab', { name: 'Modèles' }).tabIndex).toBe(-1);
    general.focus();
    fireEvent.keyDown(general, { key: 'ArrowDown' });
    const models = screen.getByRole('tab', { name: 'Modèles' });
    expect(models.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(models);
    fireEvent.keyDown(models, { key: 'ArrowUp' });
    fireEvent.keyDown(screen.getByRole('tab', { name: 'Général' }), { key: 'ArrowUp' });
    expect(screen.getByRole('tab', { name: 'À propos' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(screen.getByRole('tab', { name: 'À propos' }), { key: 'Home' });
    expect(screen.getByRole('tab', { name: 'Général' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(screen.getByRole('tab', { name: 'Général' }), { key: 'End' });
    expect(screen.getByRole('tab', { name: 'À propos' }).getAttribute('aria-selected')).toBe('true');
    // The panel is named by the section title, which stays while the search replaces the tabs.
    expect(screen.getByRole('tabpanel', { name: 'À propos' })).toBeTruthy();
  });

  it('search shows results as a listbox and choosing one opens its section', async () => {
    render(<SettingsShell />);
    const field = screen.getByRole('combobox', { name: 'Rechercher un réglage' });
    expect(field.getAttribute('aria-expanded')).toBe('false');
    fireEvent.keyDown(window, { key: 'f', metaKey: true });
    expect(document.activeElement).toBe(field);
    fireEvent.change(field, { target: { value: 'cle api' } });
    expect(screen.queryByRole('tablist')).toBeNull();
    expect(field.getAttribute('aria-expanded')).toBe('true');
    expect(field.getAttribute('aria-autocomplete')).toBe('list');
    expect(field.getAttribute('aria-controls')).toBe(screen.getByRole('listbox').id);
    const n = screen.getAllByRole('option').length;
    expect(screen.getAllByRole('status').map((s) => s.textContent)).toContain(n === 1 ? '1 réglage trouvé' : `${n} réglages trouvés`);
    const first = screen.getAllByRole('option')[0]!;
    expect(first.textContent).toContain('Clé');
    expect(field.getAttribute('aria-activedescendant')).toBe(first.id);
    fireEvent.keyDown(field, { key: 'Enter' });
    expect(screen.getByRole('tab', { name: 'Modèles' }).getAttribute('aria-selected')).toBe('true');
    await waitFor(() => expect(document.getElementById('models.keys')?.hasAttribute('data-found')).toBe(true));
  });

  it('search with no match says so; Escape clears', () => {
    render(<SettingsShell />);
    const field = screen.getByRole('combobox');
    fireEvent.change(field, { target: { value: 'zzzz' } });
    screen.getByText('Aucun réglage ne correspond.');
    fireEvent.keyDown(field, { key: 'Escape' });
    expect((field as HTMLInputElement).value).toBe('');
    screen.getByRole('tablist');
  });

  it('settings-goto selects the section and reveals the anchor', async () => {
    render(<SettingsShell />);
    await waitFor(() => expect(listeners.has('settings-goto')).toBe(true));
    act(() => listeners.get('settings-goto')!({ payload: { section: 'screen', anchor: 'screen.credentials' } }));
    expect(screen.getByRole('tab', { name: 'Contrôle de l’écran' }).getAttribute('aria-selected')).toBe('true');
    await waitFor(() => expect(document.getElementById('screen.credentials')?.hasAttribute('data-found')).toBe(true));
    // Unknown targets are ignored.
    act(() => listeners.get('settings-goto')!({ payload: { section: 'nope', anchor: '<img>' } }));
    expect(screen.getByRole('tab', { name: 'Contrôle de l’écran' }).getAttribute('aria-selected')).toBe('true');
  });

  it('opens at the section and anchor of its address', async () => {
    window.history.replaceState(null, '', '/?view=settings&section=privacy&anchor=privacy.memory_lock');
    render(<SettingsShell />);
    expect(screen.getByRole('tab', { name: 'Confidentialité et sécurité' }).getAttribute('aria-selected')).toBe('true');
    await waitFor(() => expect(document.getElementById('privacy.memory_lock')?.hasAttribute('data-found')).toBe(true));
    window.history.replaceState(null, '', '/');
  });
});
