// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, configure, fireEvent, render, screen, waitFor } from '@testing-library/react';
import fr from '../i18n/fr.json';

const t = fr.setup;

// Generous timeouts: the suite runs beside others on a busy machine.
configure({ asyncUtilTimeout: 4000 });

// Fake core: records every command; no window, no network, no macOS prompt.
const calls: { cmd: string; args?: Record<string, unknown> }[] = [];
const listeners = new Map<string, (e: { payload: unknown }) => void>();
let answers: Record<string, unknown> = {};
const settings: Record<string, unknown> = {};

const catalog = {
  entries: [],
  presets: {
    economique: {
      general: { provider: 'deepseek', model: 'ds-a' },
      complex: { provider: 'deepseek', model: 'ds-b' },
      vision: { provider: 'dashscope', model: 'qw-a' },
    },
    premium: { general: { provider: 'anthropic', model: 'an-a' }, complex: { provider: 'anthropic', model: 'an-a' }, vision: null },
    local: { general: null, complex: null, vision: null },
  },
};
const libEntry = (over: Record<string, unknown>) => ({
  id: 'qwen-small',
  label: 'Qwen small',
  repo: 'org/repo',
  revision: 'main',
  file: 'model.gguf',
  sizeBytes: 2_000_000_000,
  sha256: null,
  license: 'apache-2.0',
  source: 'recommended',
  tiers: [],
  recommended: true,
  fits: true,
  installed: false,
  verified: false,
  download: null,
  ...over,
});

function defaults(): Record<string, unknown> {
  return {
    setup_state: { step: 'welcome', completed: false },
    voice_status: { enrolled: false, mic: 'notDetermined', state: 'idle', enrolling: false },
    voice_pack_status: { files: [], missingBytes: 1_100_000_000, freeBytes: 40e9, downloading: false },
    screen_permissions: { screenRecording: 'denied', accessibility: 'denied' },
    models_catalog: catalog,
    provider_keys_status: {},
    models_local_library: { tier: 'cpu', detectedTier: 'cpu', freeBytes: 41e9, models: [libEntry({})] },
    a11y_prefs: { reduceMotion: false, increaseContrast: false, reduceTransparency: false },
  };
}

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
    calls.push({ cmd, args });
    if (cmd === 'settings_get') return settings[args!.key as string] ?? null;
    if (cmd === 'setup_set') settings[args!.key as string] = args!.value;
    return answers[cmd] ?? null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
    listeners.set(name, cb);
    return () => listeners.get(name) === cb && listeners.delete(name);
  }),
}));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({
    listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
      listeners.set(`window:${name}`, cb);
      return () => listeners.get(`window:${name}`) === cb && listeners.delete(`window:${name}`);
    }),
  }),
}));
// The orb draws with WebGL, which jsdom lacks.
vi.mock('../orb/Orb', () => ({ Orb: ({ label }: { label: string }) => <div role="img" aria-label={label} /> }));

const { SetupView } = await import('./SetupView');

const PROMPTS = ['screen_request_permission', 'voice_enroll_start'];
const cmds = () => calls.map((c) => c.cmd);
const setCalls = (key: string) => calls.filter((c) => c.cmd === 'setup_set' && c.args?.key === key);

async function openAt(step: string) {
  answers.setup_state = { step, completed: false };
  render(<SetupView />);
  await waitFor(() => expect(document.querySelector('.setup-title')).not.toBeNull());
}

beforeEach(() => {
  calls.length = 0;
  listeners.clear();
  answers = defaults();
  for (const k of Object.keys(settings)) delete settings[k];
});
afterEach(cleanup);

describe('setup assistant — welcome, privacy, models', () => {
  it('first_name_bounded', async () => {
    await openAt('welcome');
    const field = screen.getByRole('textbox', { name: t.welcome.nameLabel });
    fireEvent.change(field, { target: { value: 'A'.repeat(200) } });
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    expect(await screen.findByText(t.welcome.nameInvalid)).toBeTruthy();
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect(setCalls('user.first_name')).toHaveLength(0);
    expect(screen.getByRole('heading', { level: 1 }).textContent).toBe(t.welcome.title);

    fireEvent.change(field, { target: { value: ' Awa ' } });
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    await screen.findByRole('heading', { name: t.privacy.title });
    expect(setCalls('user.first_name').map((c) => c.args?.value)).toEqual(['Awa']);
  });

  it('step_saved_on_change', async () => {
    await openAt('welcome');
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    await screen.findByRole('heading', { name: t.privacy.title });
    fireEvent.click(screen.getByRole('button', { name: t.privacy.understood }));
    await screen.findByRole('heading', { name: t.models.title });
    fireEvent.click(screen.getByRole('button', { name: t.back }));
    await screen.findByRole('heading', { name: t.privacy.title });
    expect(setCalls('setup.step').map((c) => c.args?.value)).toEqual(['privacy', 'models', 'privacy']);
    // The progress glyph tells where the owner is.
    screen.getByRole('img', { name: fmtProgress(2, 7) });
  });

  it('continue_disabled_without_preset', async () => {
    await openAt('models');
    const cont = screen.getByRole('button', { name: t.continue }) as HTMLButtonElement;
    expect(cont.disabled).toBe(true);
    fireEvent.click(await screen.findByRole('radio', { name: new RegExp(t.models.presets.local.title) }));
    await waitFor(() => expect(cont.disabled).toBe(false));
    expect(setCalls('models.preset').map((c) => c.args?.value)).toEqual(['local']);
    expect(setCalls('models.roles')).toHaveLength(1);
    // « Plus tard » does not exist on this screen.
    expect(screen.queryByRole('button', { name: t.later })).toBeNull();
  });

  it('keys_requested_for_preset_only', async () => {
    await openAt('models');
    expect(document.querySelectorAll('input[type="password"]')).toHaveLength(0);
    fireEvent.click(await screen.findByRole('radio', { name: new RegExp(t.models.presets.economique.title) }));
    await waitFor(() => expect(document.querySelectorAll('input[type="password"]')).toHaveLength(2));
    const names = [...document.querySelectorAll('.key-name')].map((n) => n.textContent);
    expect(names).toEqual([fr.providers.deepseek, fr.providers.dashscope]);
    // Keys missing: « Continuer » waits, « Plus tard » keeps the preset and says Ifa stays local.
    const cont = screen.getByRole('button', { name: t.continue }) as HTMLButtonElement;
    expect(cont.disabled).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: t.models.keysLater }));
    screen.getByText(t.models.keysLaterNote);
    expect(cont.disabled).toBe(false);
    // The setup window cannot delete keys: no « Retirer ».
    expect(screen.queryByRole('button', { name: fr.prefs.remove })).toBeNull();
  });

  it('downloads_start_on_continue_not_on_mount', async () => {
    settings['models.preset'] = 'local';
    await openAt('models');
    await screen.findByText(new RegExp(t.models.voicePack));
    expect(cmds()).not.toContain('models_local_download');
    expect(cmds()).not.toContain('voice_pack_download');
    // Total and free space, as the owner reads them.
    screen.getByText('3,1 Go à télécharger · 41 Go libres');
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    await waitFor(() => expect(cmds()).toContain('voice_pack_download'));
    expect(calls.find((c) => c.cmd === 'models_local_download')?.args).toEqual({ params: { id: 'qwen-small' } });
  });

  it('unticked_download_not_started', async () => {
    settings['models.preset'] = 'economique';
    await openAt('models');
    const box = await screen.findByRole('checkbox', { name: new RegExp(t.models.voicePack) });
    fireEvent.click(box);
    // Keys missing for this preset.
    fireEvent.click(screen.getByRole('button', { name: t.models.keysLater }));
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    await waitFor(() => expect(cmds()).toContain('models_local_download'));
    expect(cmds()).not.toContain('voice_pack_download');
  });

  it('no_permission_command_on_mount', async () => {
    for (const step of ['welcome', 'privacy', 'models']) {
      calls.length = 0;
      await openAt(step);
      await act(async () => {
        window.dispatchEvent(new Event('focus'));
        listeners.get('models-local-progress')?.({ payload: { id: 'voice_pack', state: 'done', receivedBytes: 1, totalBytes: 1 } });
      });
      expect(cmds().filter((c) => PROMPTS.includes(c))).toEqual([]);
      cleanup();
    }
  });

  it('model_labels_plain_text', async () => {
    answers.models_local_library = {
      tier: 'cpu',
      detectedTier: 'cpu',
      freeBytes: null,
      models: [libEntry({ label: '‮evil<img src=x onerror=alert(1)>', license: '<b>mit</b>' })],
    };
    settings['models.preset'] = 'local';
    await openAt('models');
    const name = await screen.findByText(/evil/);
    expect(name.tagName).toBe('BDI');
    expect(name.textContent).not.toContain('‮');
    expect(document.querySelector('.setup img, .setup b')).toBeNull();
  });
});

describe('setup assistant — voice', () => {
  it('voice_later_saved_and_wake_skipped', async () => {
    settings['models.preset'] = 'local';
    answers.voice_pack_status = { files: [], missingBytes: 0, freeBytes: 1e10, downloading: false };
    await openAt('voice');
    screen.getByRole('heading', { name: t.voice.title });
    expect((screen.getByRole('button', { name: t.continue }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: t.later }));
    await waitFor(() => expect(setCalls('setup.voice_skipped').map((c) => c.args?.value)).toEqual([true]));
    expect(setCalls('setup.step').map((c) => c.args?.value)).toEqual(['permissions']);
    expect(cmds()).not.toContain('voice_enroll_start');
  });

  it('missing_voice_pack_offered_on_click', async () => {
    settings['models.preset'] = 'local';
    await openAt('voice');
    expect((screen.getByRole('button', { name: fr.voice.enroll.start }) as HTMLButtonElement).disabled).toBe(true);
    expect(cmds()).not.toContain('voice_pack_download');
    fireEvent.click(screen.getByRole('button', { name: /Télécharger la voix/ }));
    await waitFor(() => expect(cmds()).toContain('voice_pack_download'));
  });
});

describe('setup assistant — permissions, wake test, done', () => {
  const enrolled = () => {
    settings['models.preset'] = 'local';
    answers.voice_status = { enrolled: true, mic: 'authorized', state: 'idle', enrolling: false };
    answers.voice_pack_status = { files: [], missingBytes: 0, freeBytes: 1e10, downloading: false };
  };
  const requests = () => calls.filter((c) => c.cmd === 'screen_request_permission');

  it('permission_prompt_only_on_click', async () => {
    enrolled();
    await openAt('permissions');
    // The microphone is granted: the first card is Accessibility.
    screen.getByText(t.permissions.names.accessibility);
    await act(async () => {
      window.dispatchEvent(new Event('focus'));
      listeners.get('models-local-progress')?.({ payload: { id: 'voice_pack', state: 'done', receivedBytes: 1, totalBytes: 1 } });
      listeners.get('window:voice-event')?.({ payload: { kind: 'state', state: 'idle' } });
    });
    expect(requests()).toHaveLength(0);
    fireEvent.click(screen.getByRole('button', { name: fr.prefs.screen.permissions.allow }));
    await waitFor(() => expect(requests()).toHaveLength(1));
    expect(requests()[0]!.args).toEqual({ p: 'accessibility' });
    // macOS asks once: still refused, the card now opens System Settings instead.
    fireEvent.click(await screen.findByRole('button', { name: fr.prefs.screen.permissions.openSettings }));
    await waitFor(() => expect(cmds()).toContain('screen_open_settings'));
    expect(requests()).toHaveLength(1);
    expect(cmds()).not.toContain('voice_enroll_start');
  });

  it('one_card_at_a_time_in_order', async () => {
    settings['models.preset'] = 'local';
    answers.voice_pack_status = { files: [], missingBytes: 0, freeBytes: 1e10, downloading: false };
    await openAt('permissions');
    const seen: string[] = [];
    for (let i = 0; i < 3; i++) {
      expect(document.querySelectorAll('.perm-card')).toHaveLength(1);
      seen.push(document.querySelector('.perm-title')!.firstChild!.textContent!.trim());
      fireEvent.click(screen.getByRole('button', { name: t.later }));
    }
    const n = t.permissions.names;
    expect(seen).toEqual([n.microphone, n.accessibility, n.screenRecording]);
    // Not enrolled: no wake test, straight to the end.
    await screen.findByRole('heading', { name: t.done.title });
    // The microphone is never requested from here (its prompt is the enrollment's « Commencer »).
    expect(requests()).toHaveLength(0);
  });

  it('relaunch_note_on_screen_recording', async () => {
    enrolled();
    answers.screen_permissions = { screenRecording: 'denied', accessibility: 'granted' };
    await openAt('permissions');
    screen.getByText(t.permissions.names.screenRecording);
    screen.getByText(t.permissions.relaunch);
  });

  it('wake_success_on_verified_utterance', async () => {
    enrolled();
    await openAt('wake');
    const cont = screen.getByRole('button', { name: t.continue }) as HTMLButtonElement;
    expect(cont.disabled).toBe(true);
    screen.getByText(t.wake.listening);
    await waitFor(() => expect(listeners.has('window:voice-event')).toBe(true));
    // The setup never gets the text: an utterance alone changes nothing.
    await act(async () => listeners.get('window:voice-event')?.({ payload: { kind: 'utterance', text: 'quelle heure est-il', lang: 'fr', score: 0.9 } }));
    expect(screen.queryByText(t.wake.heard)).toBeNull();
    await act(async () => listeners.get('window:voice-event')?.({ payload: { kind: 'commandAccepted' } }));
    screen.getByText(t.wake.heard);
    expect(cont.disabled).toBe(false);
    // The shortcut is offered too.
    expect(document.querySelector('.ui-kbd')).not.toBeNull();
  });

  it('wake_rejected_message', async () => {
    enrolled();
    await openAt('wake');
    await waitFor(() => expect(listeners.has('window:voice-event')).toBe(true));
    await act(async () => listeners.get('window:voice-event')?.({ payload: { kind: 'rejected', score: 0.1 } }));
    screen.getByText(t.wake.rejected);
    expect((screen.getByRole('button', { name: t.continue }) as HTMLButtonElement).disabled).toBe(true);
    screen.getByRole('button', { name: t.later });
  });

  it('commencer_completes_once', async () => {
    enrolled();
    settings['user.first_name'] = 'Koffi';
    await openAt('done');
    await screen.findByText('Koffi');
    screen.getByText(t.done.voiceEnrolled);
    const start = screen.getByRole('button', { name: t.done.start });
    fireEvent.click(start);
    fireEvent.click(start);
    await waitFor(() => expect(cmds().filter((c) => c === 'setup_complete')).toHaveLength(1));
    fireEvent.click(screen.getByRole('button', { name: t.done.settings }));
    await waitFor(() => expect(cmds()).toContain('settings_open'));
    expect(cmds().filter((c) => c === 'setup_complete')).toHaveLength(1);
  });
});

function fmtProgress(n: number, total: number) {
  return t.progress.replace('{n}', String(n)).replace('{total}', String(total));
}
