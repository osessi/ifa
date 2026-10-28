// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';

// Fake core: records every command; no window, no network.
const calls: { cmd: string; args?: Record<string, unknown> }[] = [];
let answers: Record<string, unknown> = {};
const settings: Record<string, unknown> = {};

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
    calls.push({ cmd, args });
    if (cmd === 'settings_get') return settings[args!.key as string] ?? null;
    if (cmd === 'settings_set') settings[args!.key as string] = args!.value;
    const a = answers[cmd];
    if (a instanceof Error) throw a;
    return a ?? null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));

const { ModelSettings } = await import('./ModelSettings');

const sets = (key: string) => calls.filter((c) => c.cmd === 'settings_set' && c.args?.key === key).map((c) => c.args?.value);

beforeEach(() => {
  calls.length = 0;
  for (const k of Object.keys(settings)) delete settings[k];
  answers = {
    models_catalog: { entries: [], presets: { openrouter: { general: { provider: 'openrouter', model: 'v/text' }, complex: null, vision: null } } },
    provider_keys_status: {},
    custom_provider_keys_status: {},
    usage_summary: { rows: [] },
    models_openrouter_catalog: {
      models: [
        { id: 'v/text', label: 'Vendor Text', vision: false, priceInPerM: 0.1, priceOutPerM: 0.4 },
        { id: 'v/eyes', label: 'Vendor Eyes', vision: true, priceInPerM: 0.2, priceOutPerM: 0.8 },
      ],
    },
  };
});
afterEach(cleanup);

describe('Réglages › Modèles', () => {
  it('shows the OpenRouter key first with no role chosen, the others folded', async () => {
    render(<ModelSettings />);
    const keys = await waitFor(() => {
      const el = document.getElementById('models.keys');
      if (!el) throw new Error('not yet');
      return el;
    });
    const names = [...keys.querySelectorAll('.key-name')].map((n) => n.textContent);
    expect(names[0]).toBe(fr.providers.openrouter);
    expect(names).toContain(fr.providers.anthropic);
    expect(keys.querySelector('details.key-others')!.hasAttribute('open')).toBe(false);
    // No key: no picker, and the list is never asked for.
    expect(screen.queryByRole('combobox', { name: fmt(fr.prefs.openrouter.pickerLabel, { role: fr.prefs.roles.general }) })).toBeNull();
    expect(calls.some((c) => c.cmd === 'models_openrouter_catalog')).toBe(false);
  });

  it('warns on a role whose key is missing', async () => {
    settings['models.roles'] = { general: { provider: 'openrouter', model: 'v/text' }, complex: null, vision: null };
    render(<ModelSettings />);
    await screen.findByText(fr.prefs.keys.addOpenRouter);
  });

  it('with the key, picking a model sets provider, id, images and prices', async () => {
    answers.provider_keys_status = { openrouter: true };
    render(<ModelSettings />);
    const vision = await screen.findByRole('combobox', { name: fmt(fr.prefs.openrouter.pickerLabel, { role: fr.prefs.roles.vision }) });
    fireEvent.focus(vision);
    const list = await screen.findByRole('listbox');
    const options = within(list).getAllByRole('option');
    expect(options).toHaveLength(1);
    fireEvent.mouseDown(options[0]!);
    await waitFor(() => expect(sets('models.roles')).toHaveLength(1));
    expect(sets('models.custom')[0]).toEqual([
      { provider: 'openrouter', model: 'v/eyes', label: 'Vendor Eyes', priceInPerM: 0.2, priceOutPerM: 0.8, tools: true, vision: true },
    ]);
    expect(sets('models.roles')[0]).toMatchObject({ vision: { provider: 'openrouter', model: 'v/eyes' } });
    // Its price shows, not « prix inconnu ».
    await screen.findByText(fmt(fr.prefs.roles.price, { price: '0,20 $ / 0,80 $' }).replace(/\s+/g, ' '), { normalizer: (s) => s.replace(/\s+/g, ' ') });
    // The list checks the active model; the select above stays the only value shown.
    fireEvent.focus(vision);
    await waitFor(() => expect(within(screen.getByRole('listbox')).getByRole('option').getAttribute('aria-selected')).toBe('true'));
    expect(document.querySelector('.or-value')).toBeNull();
  });

  it('« Passer par OpenRouter » uses the listed entry, with its images flag and prices', async () => {
    answers.provider_keys_status = { openrouter: true, anthropic: true };
    settings['models.roles'] = { general: null, complex: null, vision: { provider: 'anthropic', model: 'v/eyes' } };
    render(<ModelSettings />);
    const fix = await screen.findByRole('button', { name: fr.prefs.other.useOpenRouter });
    await waitFor(() => expect((fix as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(fix);
    await waitFor(() => expect(sets('models.roles')).toHaveLength(1));
    expect(sets('models.custom')[0]).toEqual([
      { provider: 'openrouter', model: 'v/eyes', label: 'Vendor Eyes', priceInPerM: 0.2, priceOutPerM: 0.8, tools: true, vision: true },
    ]);
    expect(sets('models.roles')[0]).toMatchObject({ vision: { provider: 'openrouter', model: 'v/eyes' } });
  });

  it('« Passer par OpenRouter » keeps the old entry when the model is not listed', async () => {
    answers.provider_keys_status = { openrouter: true, anthropic: true };
    const old = { provider: 'anthropic', model: 'anthropic/unlisted', priceInPerM: 1, priceOutPerM: 2, tools: true, vision: true };
    settings['models.custom'] = [old];
    settings['models.roles'] = { general: null, complex: null, vision: { provider: 'anthropic', model: 'anthropic/unlisted' } };
    render(<ModelSettings />);
    fireEvent.click(await screen.findByRole('button', { name: fr.prefs.other.useOpenRouter }));
    await waitFor(() => expect(sets('models.roles')).toHaveLength(1));
    expect(sets('models.custom')[0]).toEqual([old, { ...old, provider: 'openrouter' }]);
  });

  it('a custom endpoint without its key says which key to add', async () => {
    answers.custom_providers_get = [{ slug: 'mine', origin: 'https://x.test' }];
    settings['models.custom'] = [{ provider: 'openai-compatible', model: 'm', baseUrl: 'https://x.test/v1', keySlug: 'mine', tools: true, vision: false }];
    settings['models.roles'] = { general: { provider: 'openai-compatible', model: 'm', baseUrl: 'https://x.test/v1' }, complex: null, vision: null };
    render(<ModelSettings />);
    await screen.findByText(fmt(fr.prefs.keys.addCustom, { name: 'mine' }));
  });

  it('a failed OpenRouter list offers « Réessayer », not « Chargement… »', async () => {
    answers.provider_keys_status = { openrouter: true };
    answers.models_openrouter_catalog = new Error('offline');
    render(<ModelSettings />);
    await screen.findAllByRole('button', { name: fr.prefs.openrouter.retry });
    expect(screen.queryByText(fr.prefs.openrouter.loading)).toBeNull();
  });

  it('offers the recommended OpenRouter preset first', async () => {
    render(<ModelSettings />);
    const cards = await screen.findAllByRole('radio');
    expect(cards[0]!.textContent).toContain(fr.prefs.preset.openrouter);
    fireEvent.click(cards[0]!);
    await waitFor(() => expect(sets('models.preset')).toEqual(['openrouter']));
  });
});
