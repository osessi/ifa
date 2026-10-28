// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, configure, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import fr from '../i18n/fr.json';
import { fmt, formatBytes } from '../i18n/format';
import { formatPricePerM } from '../agent/modelSettingsLogic';

const t = fr.setup;
// Text as Testing Library matches it: whitespace collapsed (U+202F before « : » included).
const shown = (s: string) => s.replace(/\s+/g, ' ');

// Generous timeouts: the suite runs beside others on a busy machine.
configure({ asyncUtilTimeout: 4000 });

// Fake core: records every command; no window, no network, no macOS prompt.
const calls: { cmd: string; args?: Record<string, unknown> }[] = [];
const listeners = new Map<string, (e: { payload: unknown }) => void>();
let answers: Record<string, unknown> = {};
const settings: Record<string, unknown> = {};
const windowSubs = new Map<string, Set<(e: { payload: unknown }) => void>>();

const catalog = {
  entries: [],
  presets: {
    economique: {
      general: { provider: 'deepseek', model: 'ds-a' },
      complex: { provider: 'deepseek', model: 'ds-b' },
      vision: { provider: 'dashscope', model: 'qw-a' },
    },
    premium: { general: { provider: 'anthropic', model: 'an-a' }, complex: { provider: 'anthropic', model: 'an-a' }, vision: null },
    premium_openai: { general: { provider: 'openai', model: 'oa-a' }, complex: { provider: 'openai', model: 'oa-a' }, vision: null },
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
    // A function answer computes (or throws) per call.
    const a = answers[cmd];
    return typeof a === 'function' ? (a as () => unknown)() : (a ?? null);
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
    // A window can hold several listeners per event (the wake test does): fan out to all.
    listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
      const subs = windowSubs.get(name) ?? new Set();
      windowSubs.set(name, subs.add(cb));
      listeners.set(`window:${name}`, (e) => subs.forEach((f) => f(e)));
      return () => subs.delete(cb);
    }),
  }),
}));
// The orb draws with WebGL, which jsdom lacks.
vi.mock('../orb/Orb', () => ({
  Orb: ({ label }: { label: string }) => <div role="img" aria-label={label} />,
  createOrbInput: () => ({ cursor: null, gaze: null, level: 0, levelAt: -Infinity, happyAt: -Infinity, wake: () => undefined }),
}));

const { SetupView } = await import('./SetupView');
const { WAKE_TEST_MS } = await import('./steps/WakeTest');

const errorText = fr.prefs.library.errors;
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
  windowSubs.clear();
  answers = defaults();
  for (const k of Object.keys(settings)) delete settings[k];
});
afterEach(cleanup);

describe('setup assistant — welcome, name, look, states, models', () => {
  it('welcome_says_what_ifa_is', async () => {
    await openAt('welcome');
    expect(screen.getByRole('heading', { level: 1 }).textContent).toBe(t.welcome.title);
    for (const line of t.welcome.lines) screen.getByText(shown(line));
    // No « Plus tard » before the first step, and nothing asked of macOS.
    expect(screen.queryByRole('button', { name: t.later })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: t.welcome.start }));
    await screen.findByRole('heading', { name: t.name.title });
    expect(cmds().filter((c) => PROMPTS.includes(c))).toEqual([]);
  });

  it('first_name_bounded', async () => {
    await openAt('name');
    const field = screen.getByRole('textbox', { name: t.name.nameLabel });
    fireEvent.change(field, { target: { value: 'A'.repeat(200) } });
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    expect(await screen.findByText(t.name.nameInvalid)).toBeTruthy();
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect(setCalls('user.first_name')).toHaveLength(0);
    expect(screen.getByRole('heading', { level: 1 }).textContent).toBe(t.name.title);

    fireEvent.change(field, { target: { value: ' Awa ' } });
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    await screen.findByRole('heading', { name: t.look.title });
    expect(setCalls('user.first_name').map((c) => c.args?.value)).toEqual(['Awa']);
  });

  it('step_saved_on_change', async () => {
    await openAt('welcome');
    fireEvent.click(screen.getByRole('button', { name: t.welcome.start }));
    await screen.findByRole('heading', { name: t.name.title });
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    await screen.findByRole('heading', { name: t.look.title });
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    await screen.findByRole('heading', { name: t.states.title });
    // The settings' state preview, with its captions.
    screen.getByRole('radiogroup', { name: fr.settings.general.states });
    fireEvent.click(screen.getByRole('button', { name: t.back }));
    await screen.findByRole('heading', { name: t.look.title });
    expect(setCalls('setup.step').map((c) => c.args?.value)).toEqual(['name', 'look', 'states', 'look']);
    // The progress glyph tells where the owner is.
    screen.getByRole('img', { name: fmtProgress(3, 11) });
    // The brand lockup heads the window.
    expect(document.querySelector('.setup-header [role="img"]')?.getAttribute('aria-label')).toBe(fr.brand.name);
  });

  it('look_chosen_in_setup_soft_eyes_by_default', async () => {
    await openAt('look');
    const soft = await screen.findByRole('radio', { name: 'Amandes douces' });
    expect(soft.getAttribute('aria-checked')).toBe('true');
    fireEvent.click(screen.getByRole('radio', { name: 'Pilules' }));
    await waitFor(() => expect(setCalls('orb.eyes').map((c) => c.args?.value)).toEqual(['pills']));
    // Accent, rest and theme too, written through the setup's own command and applied here at once.
    fireEvent.click(screen.getByRole('radio', { name: 'Bleu' }));
    await waitFor(() => expect(setCalls('ui.accent').map((c) => c.args?.value)).toEqual(['blue']));
    expect(document.documentElement.dataset.accent).toBe('blue');
    fireEvent.click(screen.getByRole('radio', { name: 'Immobile' }));
    await waitFor(() => expect(setCalls('orb.rest').map((c) => c.args?.value)).toEqual(['still']));
    fireEvent.click(screen.getByRole('radio', { name: 'Sombre' }));
    await waitFor(() => expect(setCalls('ui.theme').map((c) => c.args?.value)).toEqual(['dark']));
    delete document.documentElement.dataset.accent;
    delete document.documentElement.dataset.theme;
  });

  it('continue_disabled_without_preset', async () => {
    await openAt('models');
    const cont = screen.getByRole('button', { name: t.continue }) as HTMLButtonElement;
    expect(cont.disabled).toBe(true);
    fireEvent.click(await screen.findByRole('radio', { name: new RegExp(t.models.presets.local.title) }));
    await waitFor(() => expect(cont.disabled).toBe(false));
    expect(setCalls('models.preset').map((c) => c.args?.value)).toEqual(['local']);
    expect(setCalls('models.roles')).toHaveLength(1);
  });

  it('models_later_moves_on_without_a_preset', async () => {
    await openAt('models');
    fireEvent.click(screen.getByRole('button', { name: t.later }));
    await screen.findByRole('heading', { name: t.speech.title });
    expect(setCalls('models.preset')).toHaveLength(0);
    expect(setCalls('setup.step').map((c) => c.args?.value)).toEqual(['speech']);
  });

  it('categories_name_no_model', async () => {
    await openAt('models');
    const cards = await screen.findAllByRole('radio');
    expect(cards.map((c) => c.getAttribute('aria-labelledby') && document.getElementById(c.getAttribute('aria-labelledby')!)?.textContent)).toEqual(
      ['openrouter', 'economique', 'premium', 'local', 'custom'].map((id) => expect.stringContaining(t.models.presets[id as 'local'].title)),
    );
    const text = document.querySelector('.presets')!.textContent!;
    for (const name of ['DeepSeek', 'Qwen', 'Claude', 'GPT']) expect(text).not.toContain(name);
    // The recommended card comes first, with its badge.
    expect(cards[0]!.textContent).toContain(t.models.recommended);
    // « Pro »: Anthropic by default, OpenAI on a click, both premium presets.
    fireEvent.click(cards[2]!);
    await waitFor(() => expect(setCalls('models.preset').map((c) => c.args?.value)).toEqual(['premium']));
    fireEvent.click(await screen.findByRole('button', { name: fr.prefs.preset.premiumOpenai }));
    await waitFor(() => expect(setCalls('models.preset').map((c) => c.args?.value)).toEqual(['premium', 'premium_openai']));
  });

  it('custom_model_keeps_the_image_model', async () => {
    const vision = { provider: 'dashscope', model: 'qw-a' };
    settings['models.roles'] = { general: { provider: 'deepseek', model: 'ds-a' }, complex: null, vision };
    await openAt('models');
    fireEvent.click(await screen.findByRole('radio', { name: new RegExp(t.models.presets.custom.title) }));
    fireEvent.change(screen.getByRole('textbox', { name: t.models.custom.model }), { target: { value: 'vendor/model-2031' } });
    fireEvent.click(screen.getByRole('button', { name: t.models.custom.use }));
    await waitFor(() => expect(setCalls('models.roles')).toHaveLength(1));
    expect((setCalls('models.roles')[0]!.args?.value as { vision: unknown }).vision).toEqual(vision);
    await waitFor(() => expect(setCalls('models.preset')).toHaveLength(1));
    expect(screen.queryByText(shown(t.models.custom.noVision))).toBeNull();
  });

  it('custom_picks_an_openrouter_model_per_role', async () => {
    answers.provider_keys_status = { openrouter: true };
    answers.models_openrouter_catalog = {
      models: [
        { id: 'v/text', label: 'Vendor Text', vision: false, priceInPerM: 0.1, priceOutPerM: 0.4 },
        { id: 'v/eyes', label: 'Vendor Eyes', vision: true, priceInPerM: 0.2, priceOutPerM: 0.8 },
      ],
    };
    await openAt('models');
    fireEvent.click(await screen.findByRole('radio', { name: new RegExp(t.models.presets.custom.title) }));
    const vision = await screen.findByRole('combobox', { name: fmt(fr.prefs.openrouter.pickerLabel, { role: fr.prefs.roles.vision }) });
    fireEvent.focus(vision);
    // Vision lists only the models that read images.
    const list = await screen.findByRole('listbox');
    const options = within(list).getAllByRole('option');
    expect(options.map((o) => o.textContent)).toEqual([expect.stringContaining('Vendor Eyes')]);
    fireEvent.mouseDown(options[0]!);
    await waitFor(() => expect(setCalls('models.roles')).toHaveLength(1));
    // One entry goes to the core, which keeps the other stored models; setup never writes the list.
    expect(calls.filter((c) => c.cmd === 'setup_add_openrouter_model').map((c) => c.args?.entry)).toEqual([
      { provider: 'openrouter', model: 'v/eyes', label: 'Vendor Eyes', priceInPerM: 0.2, priceOutPerM: 0.8, tools: true, vision: true },
    ]);
    expect(setCalls('models.custom')).toEqual([]);
    expect(setCalls('models.roles')[0]!.args?.value).toEqual({ general: null, complex: null, vision: { provider: 'openrouter', model: 'v/eyes' } });
    await waitFor(() => expect(setCalls('models.preset').map((c) => c.args?.value)).toEqual(['custom']));
  });

  it('custom_pick_shows_the_active_model_as_the_value', async () => {
    answers.provider_keys_status = { openrouter: true };
    answers.models_openrouter_catalog = {
      models: [
        { id: 'v/text', label: 'Vendor Text', vision: false, priceInPerM: 0.1, priceOutPerM: 0.4 },
        { id: 'v/eyes', label: 'Vendor Eyes', vision: true, priceInPerM: 0.2, priceOutPerM: 0.8 },
      ],
    };
    await openAt('models');
    fireEvent.click(await screen.findByRole('radio', { name: new RegExp(t.models.presets.custom.title) }));
    const box = await screen.findByRole('combobox', { name: fmt(fr.prefs.openrouter.pickerLabel, { role: fr.prefs.roles.general }) });
    const picker = box.closest('.or-picker') as HTMLElement;
    const value = () => picker.querySelector('.or-value')!;
    expect(value().textContent).toBe(fr.prefs.roles.none);
    fireEvent.focus(box);
    fireEvent.mouseDown(within(await screen.findByRole('listbox')).getByText('Vendor Text'));
    // Saved: the entry, then the role.
    await waitFor(() => expect(setCalls('models.roles')).toHaveLength(1));
    expect(calls.filter((c) => c.cmd === 'setup_add_openrouter_model').map((c) => (c.args?.entry as { model: string }).model)).toEqual(['v/text']);
    expect(setCalls('models.roles')[0]!.args?.value).toEqual({ general: { provider: 'openrouter', model: 'v/text' }, complex: null, vision: null });
    // The field's value is the active model (name, id, price, badges), confirmed « Enregistré ».
    expect((await within(picker).findByRole('status')).textContent).toContain(fr.prefs.saved);
    expect(value().textContent).toContain('Vendor Text');
    expect(value().textContent).toContain('v/text');
    expect(value().textContent).toContain(fr.prefs.openrouter.tools);
    expect(value().textContent).toContain(fmt(fr.prefs.openrouter.price, { price: formatPricePerM(0.1, 0.4)! }));
    expect(screen.queryByText(/Modèle choisi/)).toBeNull();
    // The list checks the active model.
    fireEvent.focus(box);
    const options = within(await screen.findByRole('listbox')).getAllByRole('option');
    expect(options.map((o) => o.getAttribute('aria-selected'))).toEqual(['true', 'false']);
    expect(options[0]!.querySelector('.or-check')).not.toBeNull();
    expect(options[1]!.querySelector('.or-check')).toBeNull();
    // Searching only filters: the input holds the words, the value stays, nothing is saved.
    fireEvent.change(box, { target: { value: 'eyes' } });
    expect((box as HTMLInputElement).value).toBe('eyes');
    expect(within(screen.getByRole('listbox')).getAllByRole('option').map((o) => o.textContent)).toEqual([expect.stringContaining('Vendor Eyes')]);
    expect(value().textContent).toContain('Vendor Text');
    expect(setCalls('models.roles')).toHaveLength(1);
  });

  it('custom_picks_keep_other_models_and_follow_each_other', async () => {
    // The stored list cannot be read (brain restarting): the pick still sends only its own entry,
    // and the core keeps the stored ones (setup.rs `openrouter_upsert_keeps_every_other_entry`).
    Object.defineProperty(settings, 'models.custom', {
      configurable: true,
      enumerable: true,
      get: () => {
        throw new Error('brain restarting');
      },
    });
    answers.provider_keys_status = { openrouter: true };
    answers.models_openrouter_catalog = {
      models: [
        { id: 'v/text', label: 'Vendor Text', vision: false, priceInPerM: 0.1, priceOutPerM: 0.4 },
        { id: 'v/eyes', label: 'Vendor Eyes', vision: true, priceInPerM: 0.2, priceOutPerM: 0.8 },
      ],
    };
    await openAt('models');
    fireEvent.click(await screen.findByRole('radio', { name: new RegExp(t.models.presets.custom.title) }));
    const pick = async (role: 'general' | 'complex', name: string) => {
      const box = await screen.findByRole('combobox', { name: fmt(fr.prefs.openrouter.pickerLabel, { role: fr.prefs.roles[role] }) });
      fireEvent.focus(box);
      fireEvent.mouseDown(within(await screen.findByRole('listbox')).getByText(name));
    };
    // Two quick picks, the second before the first is saved.
    await pick('general', 'Vendor Text');
    await pick('complex', 'Vendor Eyes');
    await waitFor(() => expect(setCalls('models.roles')).toHaveLength(2));
    expect(setCalls('models.roles')[1]!.args?.value).toEqual({
      general: { provider: 'openrouter', model: 'v/text' },
      complex: { provider: 'openrouter', model: 'v/eyes' },
      vision: null,
    });
    expect(calls.filter((c) => c.cmd === 'setup_add_openrouter_model')).toHaveLength(2);
    expect(setCalls('models.custom')).toEqual([]);
  });

  it('custom_openrouter_list_failure_offers_retry', async () => {
    answers.provider_keys_status = { openrouter: true };
    answers.models_openrouter_catalog = () => {
      throw new Error('offline');
    };
    await openAt('models');
    fireEvent.click(await screen.findByRole('radio', { name: new RegExp(t.models.presets.custom.title) }));
    const retries = await screen.findAllByRole('button', { name: fr.prefs.openrouter.retry });
    expect(screen.queryByText(fr.prefs.openrouter.loading)).toBeNull();
    answers.models_openrouter_catalog = { models: [{ id: 'v/text', label: 'Vendor Text', vision: false, priceInPerM: 0.1, priceOutPerM: 0.4 }] };
    fireEvent.click(retries[0]!);
    await screen.findByRole('combobox', { name: fmt(fr.prefs.openrouter.pickerLabel, { role: fr.prefs.roles.general }) });
    expect(calls.filter((c) => c.cmd === 'models_openrouter_catalog')).toHaveLength(2);
  });

  it('custom_model_typed_freely_with_its_key', async () => {
    await openAt('models');
    fireEvent.click(await screen.findByRole('radio', { name: new RegExp(t.models.presets.custom.title) }));
    const service = screen.getByRole('combobox', { name: t.models.custom.provider }) as HTMLSelectElement;
    // OpenRouter first: one key, every model.
    expect(service.value).toBe('openrouter');
    screen.getByText(shown(t.models.custom.openrouter));
    // An empty name is refused before any write.
    fireEvent.click(screen.getByRole('button', { name: t.models.custom.use }));
    await screen.findByText(t.models.custom.modelInvalid);
    expect(setCalls('models.roles')).toHaveLength(0);
    fireEvent.change(screen.getByRole('textbox', { name: t.models.custom.model }), { target: { value: ' vendor/model-2031 ' } });
    fireEvent.click(screen.getByRole('button', { name: t.models.custom.use }));
    const choice = { provider: 'openrouter', model: 'vendor/model-2031' };
    await waitFor(() => expect(setCalls('models.preset').map((c) => c.args?.value)).toEqual(['custom']));
    expect(setCalls('models.roles').map((c) => c.args?.value)).toEqual([{ general: choice, complex: choice, vision: null }]);
    // No image model yet: the owner is told where to choose one.
    await screen.findByText(shown(t.models.custom.noVision));
    // Its key goes to the vault through the usual field; « Continuer » waits for it or « Plus tard ».
    await waitFor(() => expect(document.querySelectorAll('input[type="password"]')).toHaveLength(1));
    expect([...document.querySelectorAll('.key-name')].map((n) => n.textContent)).toEqual([fr.providers.openrouter]);
    // Endpoints with their own address are set in the settings.
    fireEvent.click(screen.getByRole('button', { name: t.models.custom.openSettings }));
    await waitFor(() => expect(calls.find((c) => c.cmd === 'settings_open')?.args).toEqual({ anchor: 'models.roles' }));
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
    // Without the local model, the note does not promise local answers.
    fireEvent.click(screen.getByRole('checkbox', { name: fmt(t.models.include, { name: 'Qwen small' }) }));
    screen.getByText(t.models.keysLaterNoLocal);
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
    for (const step of ['welcome', 'name', 'look', 'states', 'models', 'speech', 'triggers']) {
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

  it('download_error_shown_with_retry', async () => {
    settings['models.preset'] = 'local';
    await openAt('models');
    await screen.findByText(/Qwen small/);
    await act(async () =>
      listeners.get('models-local-progress')?.({
        payload: { id: 'qwen-small', state: 'error', receivedBytes: 0, totalBytes: 1, error: 'hash_mismatch' },
      }),
    );
    screen.getByText(shown(fmt(t.models.failed, { reason: errorText.hash_mismatch })));
    // The retry is refused for lack of space: the new reason replaces the old one.
    answers.models_local_download = () => {
      throw 'download: disk_full';
    };
    fireEvent.click(screen.getByRole('button', { name: t.models.retry }));
    await screen.findByText(shown(fmt(t.models.failed, { reason: errorText.disk_full })));
    expect(calls.filter((c) => c.cmd === 'models_local_download')).toHaveLength(1);
    screen.getByRole('button', { name: t.models.retry });
  });

  it('disk_warning_when_downloads_exceed_free_space', async () => {
    settings['models.preset'] = 'local';
    answers.models_local_library = { tier: 'cpu', detectedTier: 'cpu', freeBytes: 2e9, models: [libEntry({})] };
    await openAt('models');
    await screen.findByText(/Qwen small/);
    // 2 GB model + 1.1 GB voice pack + the pack's 1 GiB margin, against 2 GB free.
    const short = 2e9 + 1.1e9 + 1024 ** 3 - 2e9;
    screen.getByText(shown(fmt(t.models.notEnoughSpace, { size: formatBytes(short) })));
    // Unticking the voice pack makes it fit.
    fireEvent.click(screen.getByRole('checkbox', { name: new RegExp(t.models.voicePack) }));
    await waitFor(() => expect(screen.queryByText(/Pas assez/)).toBeNull());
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
    // The only image is the brand's own icon.
    expect(document.querySelector('.setup-screen img, .setup b')).toBeNull();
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
    expect(setCalls('setup.step').map((c) => c.args?.value)).toEqual(['triggers']);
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
  it('voice_step_without_pack_status_offers_download', async () => {
    settings['models.preset'] = 'local';
    answers.voice_pack_status = () => {
      throw new Error('brain restarting');
    };
    await openAt('voice');
    screen.getByText(new RegExp(t.voice.statusFailed.replace('.', '\\.')));
    expect(screen.queryByRole('button', { name: /Télécharger la voix/ })).toBeNull();
    // « Réessayer » reads the status again; the download is then offered.
    answers.voice_pack_status = defaults().voice_pack_status;
    answers.voice_pack_download = { error: 'disk_full' };
    fireEvent.click(screen.getByRole('button', { name: fr.setup.retry }));
    fireEvent.click(await screen.findByRole('button', { name: /Télécharger la voix/ }));
    // A refused download says why and offers « Réessayer ».
    await screen.findByText(shown(fmt(fr.voice.settings.pack.failed, { reason: errorText.disk_full })));
    screen.getByRole('button', { name: fr.voice.settings.pack.retry });
    expect(cmds().filter((c) => c === 'voice_pack_download')).toHaveLength(1);
  });
});

describe('setup assistant — re-opened from the settings', () => {
  it('reopened_assistant_enrolls_a_first_voice', async () => {
    settings['models.preset'] = 'local';
    answers.voice_pack_status = { files: [], missingBytes: 0, freeBytes: 1e10, downloading: false };
    answers.setup_state = { step: 'voice', completed: true };
    render(<SetupView />);
    // No voiceprint yet: the enrollment runs here.
    const start = await screen.findByRole('button', { name: fr.voice.enroll.start });
    expect((start as HTMLButtonElement).disabled).toBe(false);
    expect(screen.queryByText(shown(t.voice.reenrollInSettings))).toBeNull();
    expect((screen.getByRole('button', { name: t.continue }) as HTMLButtonElement).disabled).toBe(true);
    screen.getByRole('button', { name: t.later });
  });

  it('reopened_assistant_sends_voice_reenrollment_to_the_settings', async () => {
    settings['models.preset'] = 'local';
    answers.voice_status = { enrolled: true, mic: 'authorized', state: 'idle', enrolling: false };
    answers.setup_state = { step: 'voice', completed: true };
    render(<SetupView />);
    await screen.findByText(shown(t.voice.reenrollInSettings));
    expect(screen.queryByRole('button', { name: fr.voice.enroll.start })).toBeNull();
    expect((screen.getByRole('button', { name: t.continue }) as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: t.voice.openVoiceSettings }));
    await waitFor(() => expect(calls.find((c) => c.cmd === 'settings_open')?.args).toEqual({ anchor: 'voice.enroll' }));
  });
});

describe('setup assistant — Ifa\'s voice, triggers', () => {
  it('voice_heard_and_chosen_on_click', async () => {
    answers.voice_list_voices = [
      { id: 'v-fr', name: 'Thomas', lang: 'fr-FR', quality: 'default' },
      { id: 'v-en', name: 'Samantha', lang: 'en-US', quality: 'default' },
    ];
    await openAt('speech');
    // French voices only (and the system default), nothing spoken on mount.
    await screen.findByRole('radio', { name: /Thomas/ });
    expect(screen.queryByRole('radio', { name: /Samantha/ })).toBeNull();
    expect(cmds()).not.toContain('voice_say');
    fireEvent.click(screen.getByRole('button', { name: fmt(t.speech.play, { name: 'Thomas' }) }));
    await waitFor(() => expect(cmds()).toContain('voice_say'));
    expect(calls.find((c) => c.cmd === 'voice_set_voice')?.args).toEqual({ id: 'v-fr' });
    expect((screen.getByRole('radio', { name: /Thomas/ }) as HTMLInputElement).checked).toBe(true);
  });

  it('voice_unavailable_said', async () => {
    answers.voice_list_voices = [];
    answers.voice_say = () => {
      throw new Error('voix indisponible');
    };
    await openAt('speech');
    await screen.findByText(shown(t.speech.empty));
    fireEvent.click(await screen.findByRole('button', { name: fmt(t.speech.play, { name: fr.voice.settings.defaultVoice }) }));
    await screen.findByText(t.speech.sayFailed);
  });

  it('triggers_show_shortcuts_and_switch_taps', async () => {
    settings['voice.ptt_shortcut'] = 'Alt+Shift+Space';
    answers.voice_pack_status = { files: [], missingBytes: 0, freeBytes: 1e10, downloading: false };
    await openAt('triggers');
    screen.getByText(shown(t.triggers.wake));
    const taps = await screen.findByRole('switch', { name: t.triggers.taps });
    expect(taps.getAttribute('aria-checked')).toBe('false');
    // Without an enrolled voice, the hint says taps wait for it.
    screen.getByText(shown(`${t.triggers.tapsHint} ${t.triggers.tapsNeedVoice}`));
    fireEvent.click(taps);
    await waitFor(() => expect(setCalls('triggers.taps_enabled').map((c) => c.args?.value)).toEqual([true]));
    expect(taps.getAttribute('aria-checked')).toBe('true');
    // Shortcuts are shown, never registered from here.
    expect(cmds()).not.toContain('agent_shortcut_set');
    expect(cmds()).not.toContain('voice_set_ptt_shortcut');
  });
});

describe('setup assistant — brain restart during a download', () => {
  it('stale_pack_progress_cleared_when_the_brain_restarts', async () => {
    settings['models.preset'] = 'local';
    answers.voice_pack_status = { files: [], missingBytes: 1_100_000_000, freeBytes: 40e9, downloading: true };
    await openAt('voice');
    await act(async () =>
      listeners.get('models-local-progress')?.({ payload: { id: 'voice_pack', state: 'downloading', receivedBytes: 4e8, totalBytes: 1e9 } }),
    );
    expect(screen.queryByRole('button', { name: /Télécharger la voix/ })).toBeNull();
    // The brain died mid-download: no terminal event, then a new brain that runs nothing.
    answers.voice_pack_status = defaults().voice_pack_status;
    await act(async () => listeners.get('brain-status')?.({ payload: { kind: 'ready' } }));
    fireEvent.click(await screen.findByRole('button', { name: /Télécharger la voix/ }));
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

  it('screen_control_cards_marked_essential', async () => {
    enrolled();
    await openAt('permissions');
    screen.getByText(t.permissions.names.accessibility);
    screen.getByText(t.permissions.essential);
    expect(document.querySelector('.perm-card[data-essential]')).not.toBeNull();
  });

  it('relaunch_note_on_screen_recording', async () => {
    enrolled();
    answers.screen_permissions = { screenRecording: 'denied', accessibility: 'granted' };
    await openAt('permissions');
    screen.getByText(t.permissions.names.screenRecording);
    screen.getByText(shown(t.permissions.relaunch));
    // No restart before the owner asked macOS; then Ifa offers its own « Redémarrer Ifa ».
    expect(screen.queryByRole('button', { name: fr.prefs.screen.permissions.relaunch })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: fr.prefs.screen.permissions.allow }));
    fireEvent.click(await screen.findByRole('button', { name: fr.prefs.screen.permissions.relaunch }));
    await waitFor(() => expect(cmds()).toContain('app_relaunch'));
  });

  it('all_granted_permissions_start_at_the_last_card', async () => {
    enrolled();
    answers.screen_permissions = { screenRecording: 'granted', accessibility: 'granted' };
    await openAt('permissions');
    screen.getByText(fmtCard(3, 3));
    expect((screen.getByRole('button', { name: t.continue }) as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: t.continue }));
    await screen.findByRole('heading', { name: t.wake.title });
  });

  it('wake_timeout_offers_retry', async () => {
    enrolled();
    const timers = vi.spyOn(window, 'setTimeout');
    await openAt('wake');
    // Passive effects may still be pending when the title shows: wait for the round's timer.
    const rounds = () => timers.mock.calls.filter(([, ms]) => ms === WAKE_TEST_MS);
    await waitFor(() => expect(rounds().length).toBe(1));
    await act(async () => (rounds()[0]![0] as () => void)());
    screen.getByText(t.wake.timeout);
    fireEvent.click(screen.getByRole('button', { name: t.wake.retry }));
    screen.getByText(t.wake.listening);
    // A new round with its own timer: heard this time.
    await waitFor(() => expect(rounds().length).toBe(2));
    await act(async () => listeners.get('window:voice-event')?.({ payload: { kind: 'commandAccepted' } }));
    screen.getByText(t.wake.heard);
    timers.mockRestore();
  });

  it('commencer_enabled_again_when_completion_fails', async () => {
    enrolled();
    let fail = true;
    answers.setup_complete = () => {
      if (fail) throw new Error('brain');
      return null;
    };
    await openAt('done');
    const start = screen.getByRole('button', { name: t.done.start }) as HTMLButtonElement;
    fireEvent.click(start);
    await waitFor(() => expect(start.disabled).toBe(false));
    fail = false;
    fireEvent.click(start);
    await waitFor(() => expect(cmds().filter((c) => c === 'setup_complete')).toHaveLength(2));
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

  it('never_asked_microphone_goes_to_enrollment', async () => {
    settings['models.preset'] = 'local';
    answers.voice_pack_status = { files: [], missingBytes: 0, freeBytes: 1e10, downloading: false };
    await openAt('permissions');
    screen.getByText(t.permissions.names.microphone);
    screen.getByText(t.permissions.micFirst);
    fireEvent.click(screen.getByRole('button', { name: fr.prefs.screen.permissions.allow }));
    // « Autoriser » leads to the enrollment, whose « Commencer » asks for the microphone.
    await screen.findByRole('heading', { name: t.voice.title });
    expect(cmds().filter((c) => PROMPTS.includes(c))).toEqual([]);
    expect(cmds()).not.toContain('voice_open_mic_settings');
  });

  it('wake_shows_engine_reason', async () => {
    enrolled();
    answers.voice_status = { enrolled: true, mic: 'authorized', state: 'disabled', reason: 'micUnavailable', enrolling: false };
    await openAt('wake');
    await screen.findByText(shown(fmt(t.wake.disabled, { reason: fr.voice.disabled.micUnavailable })));
    expect(screen.queryByText(t.wake.listening)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: fr.voice.settings.openMicSettings }));
    await waitFor(() => expect(cmds()).toContain('voice_open_mic_settings'));
    // The engine starts listening: the screen follows the state event.
    await act(async () => listeners.get('window:voice-event')?.({ payload: { kind: 'state', state: 'idle' } }));
    screen.getByText(t.wake.listening);
    // Another reason offers the way back to the voice step.
    await act(async () => listeners.get('window:voice-event')?.({ payload: { kind: 'state', state: 'disabled', reason: 'modelsMissing' } }));
    fireEvent.click(screen.getByRole('button', { name: t.wake.backToVoice }));
    await screen.findByRole('heading', { name: t.voice.title });
  });

  it('reopened_completed_assistant_starts_at_welcome', async () => {
    // « Revoir l'assistant »: setup completed, saved step 'done' (left by « Commencer »).
    answers.setup_state = { step: 'done', completed: true };
    render(<SetupView />);
    await screen.findByRole('heading', { name: t.welcome.title });
    expect(screen.queryByRole('button', { name: t.done.start })).toBeNull();
    expect(cmds()).not.toContain('setup_complete');
    // A first run left on the last screen still resumes there.
    cleanup();
    answers.setup_state = { step: 'done', completed: false };
    render(<SetupView />);
    await screen.findByRole('button', { name: t.done.start });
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

describe('setup assistant — loading', () => {
  it('loading_retries_on_focus', async () => {
    let n = 0;
    answers.setup_state = () => {
      if (n++ === 0) throw new Error('brain not ready');
      return { step: 'welcome', completed: false };
    };
    render(<SetupView />);
    await screen.findByText(t.loading);
    await act(async () => window.dispatchEvent(new Event('focus')));
    // Well before the 1 s back-off: the focus brought the screen.
    await waitFor(() => screen.getByRole('heading', { name: t.welcome.title }), { timeout: 500 });
  });
});

function fmtCard(n: number, total: number) {
  return fmt(t.permissions.cardOf, { n, total });
}

function fmtProgress(n: number, total: number) {
  return t.progress.replace('{n}', String(n)).replace('{total}', String(total));
}
