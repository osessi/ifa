import { describe, expect, it } from 'vitest';
import {
  KEYED_PROVIDERS,
  costTotals,
  customFromOpenRouter,
  defaultOtherProvider,
  fallbackNote,
  formatPricePerM,
  keyBlock,
  looksLikeOpenRouterId,
  missingKey,
  openRouterOptions,
  parseOpenRouterModels,
  rerouteToOpenRouter,
  isAllowedBaseUrl,
  isAllowedOllamaUrl,
  keyFields,
  parseCatalog,
  readRoles,
  roleOptions,
  rolesForPreset,
  setReplyChannel,
  shortcutFromKey,
  shortcutLabel,
  withCustomModel,
  type CatalogEntry,
  type CustomModel,
  type OpenRouterModel,
  type RolesConfig,
} from './modelSettingsLogic';

// Identifiants fictifs : les vrais vivent dans le catalogue du cerveau, lu à l'exécution.
const catalogPayload = {
  entries: [
    { id: 'ds-a', provider: 'deepseek', label: 'DS A', roles: ['general'], vision: true, priceInPerM: 0.3, priceOutPerM: 1.2 },
    { id: 'ds-b', provider: 'deepseek', label: 'DS B', roles: ['general', 'complex'], vision: false, priceInPerM: 1.32, priceOutPerM: 3.96 },
    { id: 'qw-a', provider: 'dashscope', label: 'QW A', roles: ['general', 'vision'], vision: true, priceInPerM: null, priceOutPerM: null },
    { id: 'an-a', provider: 'anthropic', label: 'AN A', roles: ['general', 'complex', 'vision'], vision: true, priceInPerM: 2, priceOutPerM: 10 },
  ],
  presets: {
    economique: {
      general: { provider: 'deepseek', model: 'ds-a' },
      complex: { provider: 'deepseek', model: 'ds-b' },
      vision: { provider: 'dashscope', model: 'qw-a' },
    },
    premium: {
      general: { provider: 'anthropic', model: 'an-a' },
      complex: { provider: 'anthropic', model: 'an-a' },
      vision: { provider: 'anthropic', model: 'an-a' },
    },
    local: { general: null, complex: null, vision: null },
  },
};

const catalog = parseCatalog(catalogPayload);
const none: RolesConfig = { general: null, complex: null, vision: null };

describe('model settings logic', () => {
  it('economique preset needs only the DeepSeek and DashScope keys', () => {
    const roles = rolesForPreset(catalog, 'economique')!;
    expect(keyFields(roles, [])).toEqual([
      { kind: 'builtin', provider: 'deepseek' },
      { kind: 'builtin', provider: 'dashscope' },
    ]);
  });

  it('local preset needs no key at all', () => {
    expect(keyFields(rolesForPreset(catalog, 'local')!, [])).toEqual([]);
    expect(keyFields(none, [])).toEqual([]);
  });

  it('keyless providers ask nothing; a keyed custom endpoint asks its own key', () => {
    const custom: CustomModel[] = [
      { provider: 'openai-compatible', model: 'x', baseUrl: 'https://llm.example/v1', keySlug: 'maison', tools: true, vision: false },
    ];
    const roles: RolesConfig = {
      general: { provider: 'ollama', model: 'llama' },
      complex: { provider: 'openai-compatible', model: 'x', baseUrl: 'https://llm.example/v1' },
      vision: { provider: 'local', model: 'qwen-local' },
    };
    expect(keyFields(roles, custom)).toEqual([{ kind: 'custom', slug: 'maison' }]);
  });

  it('unchecking both reply channels is impossible', () => {
    const both = { text: true, voice: true };
    // Spoken-only answers: the text can be turned off.
    expect(setReplyChannel(both, 'text', false)).toEqual({ text: false, voice: true });
    expect(setReplyChannel(both, 'voice', false)).toEqual({ text: true, voice: false });
    expect(setReplyChannel({ text: false, voice: true }, 'voice', false)).toEqual({ text: false, voice: true });
    expect(setReplyChannel({ text: true, voice: false }, 'text', false)).toEqual({ text: true, voice: false });
  });

  it('offers per-role options from the catalogue, custom and local models', () => {
    const custom: CustomModel[] = [{ provider: 'mistral', model: 'mine', label: 'Le mien', tools: true, vision: true }];
    const vision = roleOptions('vision', catalog.entries, custom, [{ id: 'q-local', label: 'Q local' }]);
    expect(vision.map((o) => o.choice.model)).toEqual(['mine', 'qw-a', 'an-a']);
    const complex = roleOptions('complex', catalog.entries, custom, [{ id: 'q-local', label: 'Q local' }]);
    expect(complex.map((o) => o.choice.model)).toEqual(['mine', 'ds-b', 'an-a', 'q-local']);
    expect(complex.find((o) => o.choice.model === 'ds-b')!.price).toBe('1,32 $ / 3,96 $');
    expect(vision.find((o) => o.choice.model === 'qw-a')!.price).toBeNull();
  });

  it('notes the fallback of an empty role', () => {
    const general = { provider: 'deepseek', model: 'ds-a' };
    expect(fallbackNote('complex', { ...none, general })).toBe('general');
    expect(fallbackNote('complex', none)).toBe('local_simple');
    expect(fallbackNote('general', none)).toBe('local_simple');
    expect(fallbackNote('vision', none)).toBe('no_vision');
    expect(fallbackNote('general', { ...none, general })).toBeNull();
  });

  it('reads roles case by case and rejects unknown shapes', () => {
    expect(readRoles({ general: { provider: 'deepseek', model: 'ds-a' }, complex: 3 })).toEqual({
      general: { provider: 'deepseek', model: 'ds-a' },
      complex: null,
      vision: null,
    });
    expect(readRoles(null)).toEqual(none);
  });

  it('adds a custom model once', () => {
    const m: CustomModel = { provider: 'mistral', model: 'x', tools: true, vision: false };
    expect(withCustomModel([m], { ...m, vision: true })).toEqual([{ ...m, vision: true }]);
    expect(withCustomModel([], m)).toEqual([m]);
  });

  it('totals today and the last 30 days', () => {
    const rows = [
      { day: '2026-10-20', provider: 'p', model: 'a', inputTokens: 1, outputTokens: 1, costUsd: 0.25 },
      { day: '2026-10-20', provider: 'p', model: 'b', inputTokens: 1, outputTokens: 1, costUsd: null },
      { day: '2026-10-02', provider: 'p', model: 'a', inputTokens: 1, outputTokens: 1, costUsd: 1 },
    ];
    expect(costTotals(rows, '2026-10-20')).toEqual({ today: 0.25, month: 1.25, unknown: true });
    expect(costTotals([], '2026-10-20')).toEqual({ today: 0, month: 0, unknown: false });
  });

  it('turns a key press into a shortcut, modifiers required', () => {
    const key = (code: string, mods: Partial<Record<'metaKey' | 'ctrlKey' | 'altKey' | 'shiftKey', boolean>>) => ({
      code,
      metaKey: false,
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      ...mods,
    });
    expect(shortcutFromKey(key('Space', { metaKey: true, shiftKey: true }))).toBe('CommandOrControl+Shift+Space');
    expect(shortcutFromKey(key('KeyK', { altKey: true }))).toBe('Alt+K');
    expect(shortcutFromKey(key('Digit3', { ctrlKey: true }))).toBe('Control+3');
    expect(shortcutFromKey(key('KeyK', {}))).toBeNull();
    expect(shortcutFromKey(key('KeyK', { shiftKey: true }))).toBeNull();
    expect(shortcutFromKey(key('ShiftLeft', { shiftKey: true, metaKey: true }))).toBeNull();
    expect(shortcutLabel('CommandOrControl+Shift+Space')).toBe('⌘ ⇧ Espace');
  });

  it('catalog parsing ignores malformed entries', () => {
    const parsed = parseCatalog({ entries: [{ id: 1 }, catalogPayload.entries[0]], presets: { local: 'x' } });
    expect(parsed.entries.map((e: CatalogEntry) => e.id)).toEqual(['ds-a']);
    expect(rolesForPreset(parsed, 'local')).toBeNull();
  });
});

describe('base URL rules', () => {
  it('custom endpoints: https, or http on the literal loopback, never userinfo', () => {
    for (const ok of ['https://llm.example/v1', 'http://127.0.0.1:8080/v1', 'http://localhost:1234', 'http://[::1]:9/v1']) {
      expect(isAllowedBaseUrl(ok), ok).toBe(true);
    }
    for (const bad of ['http://llm.example/v1', 'http://localhost.evil.example/v1', 'https://u:p@llm.example/v1', 'https://u@llm.example', 'ftp://x', 'file:///etc', 'pas une url', '']) {
      expect(isAllowedBaseUrl(bad), bad).toBe(false);
    }
  });

  it('ollama: http or https, never userinfo', () => {
    expect(isAllowedOllamaUrl('http://192.168.1.20:11434/v1')).toBe(true);
    expect(isAllowedOllamaUrl('https://ollama.example')).toBe(true);
    for (const bad of ['http://u:p@127.0.0.1:11434', 'file:///x', 'javascript:alert(1)', 'x']) {
      expect(isAllowedOllamaUrl(bad), bad).toBe(false);
    }
  });
});

describe('OpenRouter first', () => {
  const none: RolesConfig = { general: null, complex: null, vision: null };
  const models: OpenRouterModel[] = [
    { id: 'v/text', label: 'Vendor Text', vision: false, priceInPerM: 0.1, priceOutPerM: 0.4 },
    { id: 'v/eyes', label: 'Vendor Eyes', vision: true, priceInPerM: 0.2, priceOutPerM: 0.8 },
    { id: 'w/eyes-pro', label: 'Other Eyes Pro', vision: true, priceInPerM: null, priceOutPerM: null },
  ];

  it('the key block always lists OpenRouter apart, the others folded unless a role uses one', () => {
    for (const roles of [none, { ...none, general: { provider: 'deepseek', model: 'x' } }]) {
      const block = keyBlock(roles);
      expect(block.others).not.toContain('openrouter');
      expect(block.others).toEqual(KEYED_PROVIDERS.filter((p) => p !== 'openrouter'));
    }
    expect(keyBlock(none).othersOpen).toBe(false);
    expect(keyBlock({ ...none, general: { provider: 'openrouter', model: 'v/text' } }).othersOpen).toBe(false);
    expect(keyBlock({ ...none, vision: { provider: 'dashscope', model: 'q' } }).othersOpen).toBe(true);
  });

  it('the picker keeps image readers for vision and filters by words of name or id', () => {
    expect(openRouterOptions(models, 'general', '').map((m) => m.id)).toEqual(['v/text', 'v/eyes', 'w/eyes-pro']);
    expect(openRouterOptions(models, 'vision', '').map((m) => m.id)).toEqual(['v/eyes', 'w/eyes-pro']);
    expect(openRouterOptions(models, 'complex', 'EYES pro').map((m) => m.id)).toEqual(['w/eyes-pro']);
    expect(openRouterOptions(models, 'general', 'vendor', 1)).toHaveLength(1);
  });

  it('choosing sets provider, id, image flag and prices', () => {
    const entry = customFromOpenRouter(models[1]!);
    expect(entry).toEqual({ provider: 'openrouter', model: 'v/eyes', label: 'Vendor Eyes', priceInPerM: 0.2, priceOutPerM: 0.8, tools: true, vision: true });
    // Once saved, the role row shows its price, not « prix inconnu ».
    const opts = roleOptions('vision', [], [entry], []);
    expect(opts[0]).toMatchObject({ choice: { provider: 'openrouter', model: 'v/eyes' }, price: formatPricePerM(0.2, 0.8) });
    expect(roleOptions('vision', [], [customFromOpenRouter(models[0]!)], [])).toEqual([]);
  });

  it('parses the brain list, skipping bad entries', () => {
    expect(parseOpenRouterModels({ models: [...models, { id: 3 }, { id: 'x', label: 'x', vision: 'yes', priceInPerM: 0, priceOutPerM: 0 }] })).toEqual(models);
    expect(parseOpenRouterModels(null)).toEqual([]);
  });

  it('warns on a role whose key is missing', () => {
    const or = { provider: 'openrouter', model: 'v/text' };
    expect(missingKey(or, {}, {}, [])).toEqual({ kind: 'builtin', provider: 'openrouter' });
    expect(missingKey(or, { openrouter: true }, {}, [])).toBeNull();
    expect(missingKey({ provider: 'ollama', model: 'm' }, {}, {}, [])).toBeNull();
    expect(missingKey(null, {}, {}, [])).toBeNull();
    const compat: CustomModel = { provider: 'openai-compatible', model: 'm', baseUrl: 'https://x.test/v1', keySlug: 'mine', tools: true, vision: false };
    expect(missingKey({ provider: 'openai-compatible', model: 'm', baseUrl: 'https://x.test/v1' }, {}, {}, [compat])).toEqual({ kind: 'custom', slug: 'mine' });
  });

  it('« Autre modèle » defaults to OpenRouter, or the provider whose key is saved', () => {
    expect(defaultOtherProvider({})).toBe('openrouter');
    expect(defaultOtherProvider({ openrouter: true, anthropic: true })).toBe('openrouter');
    expect(defaultOtherProvider({ anthropic: true })).toBe('anthropic');
  });

  it('« Passer par OpenRouter » never turns images off blindly', () => {
    const choice = { provider: 'anthropic', model: 'v/eyes' };
    expect(rerouteToOpenRouter(choice, [], models)).toEqual({ entry: customFromOpenRouter(models[1]!) });
    const old: CustomModel = { provider: 'anthropic', model: 'v/gone', priceInPerM: 1, priceOutPerM: 2, tools: true, vision: true };
    expect(rerouteToOpenRouter({ provider: 'anthropic', model: 'v/gone' }, [old], null)).toEqual({ entry: { ...old, provider: 'openrouter' } });
    // No old entry: wait for the list; listed nowhere: a plain choice.
    expect(rerouteToOpenRouter({ provider: 'anthropic', model: 'v/none' }, [], null)).toBeNull();
    expect(rerouteToOpenRouter({ provider: 'anthropic', model: 'v/none' }, [], [])).toBeNull();
    expect(rerouteToOpenRouter({ provider: 'anthropic', model: 'v/none' }, [], models)).toEqual({ choice: { provider: 'openrouter', model: 'v/none' } });
  });

  it('spots an OpenRouter id typed for a direct provider', () => {
    expect(looksLikeOpenRouterId('anthropic', 'anthropic/claude-x')).toBe(true);
    expect(looksLikeOpenRouterId('openrouter', 'anthropic/claude-x')).toBe(false);
    expect(looksLikeOpenRouterId('anthropic', 'claude-x')).toBe(false);
    expect(looksLikeOpenRouterId('openai-compatible', 'org/model')).toBe(false);
  });
});

describe('role rows fit their card', () => {
  const css = import.meta.glob<string>('../index.css', { query: '?raw', import: 'default', eager: true })['../index.css']!;
  const rule = (sel: string) => css.match(new RegExp(`(?:^|\\n)${sel.replace(/[.*]/g, '\\$&')} \\{([^}]*)\\}`))?.[1] ?? '';

  it('no column, form or field can widen past its container', () => {
    expect(rule('.role-row')).toMatch(/grid-template-columns:\s*minmax\(0,\s*170px\)\s+minmax\(0,\s*1fr\)/);
    expect(rule('.role-body')).toMatch(/min-width:\s*0/);
    expect(rule('.other-form')).toMatch(/min-width:\s*0/);
    expect(rule('.field')).toMatch(/min-width:\s*0/);
    expect(rule('.other-form .inline-form')).toMatch(/flex-wrap:\s*wrap/);
    expect(rule('.key-row')).toMatch(/flex-wrap:\s*wrap/);
    expect(rule('.or-list')).toMatch(/overflow-y:\s*auto/);
  });
});
