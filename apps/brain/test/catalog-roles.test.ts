import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { CATALOG, PRESETS, catalogEntry, type PresetId } from '../src/models/catalog.js';
import {
  DEFAULT_ROLES,
  applyPreset,
  providersNeeded,
  readPreset,
  readRolesConfig,
  resolveFromSettings,
  resolveRole,
} from '../src/models/roles.js';
import type { RolesConfig } from '../src/models/types.js';
import { availableModels, modelClientFor, readCustomModels, resolveApiKey } from '../src/models/custom.js';
import { ModelError } from '../src/models/types.js';
import { PRESET_IDS, presetSettingSchema } from '@ifa/protocol';
import { capReached, recordUsage, todayCostUsd, usageSummary } from '../src/models/usage.js';
import { openDatabase } from '../src/db/open.js';
import { setSetting } from '../src/settings/store.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const SRC = fileURLToPath(new URL('../src', import.meta.url));

function sourceFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? sourceFiles(path) : /\.(ts|tsx|js|mjs|json)$/.test(name) ? [path] : [];
  });
}

const choice = (provider: string, model: string) => ({ provider, model }) as RolesConfig['general'];

describe('catalogue', () => {
  it('catalog_is_single_source', () => {
    const ids = CATALOG.map((e) => e.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const entry of CATALOG) {
      expect(entry.verifiedAt).toMatch(/^\d{4}-\d{2}-\d{2}$/);
      for (const price of [entry.priceInPerM, entry.priceOutPerM]) {
        expect(price === null || (Number.isFinite(price) && price >= 0)).toBe(true);
      }
      if (entry.roles.includes('vision')) expect(entry.vision).toBe(true);
    }
    for (const [presetId, preset] of Object.entries(PRESETS)) {
      for (const [slot, id] of Object.entries(preset)) {
        const entry = catalogEntry(id as string);
        expect(entry, `${presetId}.${slot} = ${id}`).toBeDefined();
        expect(entry!.roles).toContain(slot);
        if (slot === 'vision') expect(entry!.vision).toBe(true);
      }
    }

    // Aucun identifiant du catalogue ailleurs que dans catalog.ts (et le tableau des paliers locaux).
    const allowed = new Set([join(SRC, 'models', 'catalog.ts'), join(SRC, 'models', 'local', 'tiers.ts')]);
    const offenders: string[] = [];
    for (const file of sourceFiles(SRC)) {
      if (allowed.has(file)) continue;
      const text = readFileSync(file, 'utf8');
      for (const id of ids) {
        if (text.includes(id)) offenders.push(`${relative(SRC, file).split(sep).join('/')}: ${id}`);
      }
    }
    expect(offenders).toEqual([]);
  });

  it('presets_have_expected_shape', () => {
    expect(Object.keys(PRESETS).sort()).toEqual(['economique', 'local', 'openrouter', 'premium', 'premium_openai']);
    // Owner's recommended setup: one OpenRouter key.
    expect(PRESETS.openrouter).toEqual({ general: 'deepseek/deepseek-v4.1-flash-1017', complex: 'anthropic/claude-haiku-5.5', vision: 'anthropic/claude-haiku-5.5' });
    expect(providersNeeded(applyPreset('openrouter'))).toEqual(['openrouter']);
    // V4.1 Flash beats V4 Pro 0813 for less: the direct-DeepSeek preset uses it for both text roles.
    expect(PRESETS.economique).toMatchObject({ general: 'deepseek-flash', complex: 'deepseek-flash' });
    expect(PRESETS.local).toEqual({});
    const providerOf = (preset: PresetId, slot: 'general' | 'complex' | 'vision') =>
      catalogEntry(PRESETS[preset][slot]!)!.provider;
    expect(providerOf('economique', 'general')).toBe('deepseek');
    expect(providerOf('economique', 'complex')).toBe('deepseek');
    expect(providerOf('economique', 'vision')).toBe('dashscope');
    for (const slot of ['general', 'complex', 'vision'] as const) {
      expect(providerOf('premium', slot)).toBe('anthropic');
      expect(providerOf('premium_openai', slot)).toBe('openai');
    }
  });
});

describe('rôles', () => {
  it('default_roles_impose_no_provider', () => {
    expect(DEFAULT_ROLES).toEqual({ general: null, complex: null, vision: null });
    expect(readRolesConfig({ get: () => null })).toEqual(DEFAULT_ROLES);
    expect(readRolesConfig({ get: () => ({ general: 'nope' }) })).toEqual(DEFAULT_ROLES);
    const roles = { general: choice('deepseek', 'x'), complex: null, vision: null };
    expect(readRolesConfig({ get: (k) => (k === 'models.roles' ? roles : null) })).toEqual(roles);
    // Lecture case par case : une case invalide n'efface pas les autres.
    const partial = { general: choice('deepseek', 'x'), complex: { provider: 'inconnu', model: 'y' }, vision: 42 };
    expect(readRolesConfig({ get: () => partial })).toEqual({ general: choice('deepseek', 'x'), complex: null, vision: null });
    // Un modèle compatible OpenAI porte son URL, https sauf boucle locale.
    const compat = { provider: 'openai-compatible', model: 'm', baseUrl: 'http://evil.example.test/v1' };
    expect(readRolesConfig({ get: () => ({ general: compat, complex: null, vision: null }) }).general).toBeNull();
    expect(readPreset({ get: () => null })).toBeNull();
    expect(readPreset({ get: () => 'economique' })).toBe('economique');
    expect(readPreset({ get: () => 'custom' })).toBe('custom');
    expect(readPreset({ get: () => 'toString' })).toBeNull();
  });

  it('role_fallbacks', () => {
    const general = choice('deepseek', 'g');
    const complex = choice('anthropic', 'c');
    // Modèle d'image du catalogue (capacité déclarée).
    const vision = choice('dashscope', 'qwen3.7-flash');
    const pick = (r: ReturnType<typeof resolveRole>) => ({ role: r.role, choice: r.choice });
    expect(pick(resolveRole('complex', { general, complex, vision }))).toEqual({ role: 'complex', choice: complex });
    expect(pick(resolveRole('complex', { general, complex: null, vision }))).toEqual({ role: 'general', choice: general });
    expect(resolveRole('complex', DEFAULT_ROLES)).toEqual({ role: 'local_simple', choice: null, info: null });
    expect(resolveRole('general', DEFAULT_ROLES)).toEqual({ role: 'local_simple', choice: null, info: null });
    expect(pick(resolveRole('general', { general, complex, vision }))).toEqual({ role: 'general', choice: general });
    expect(pick(resolveRole('local_simple', { general, complex, vision }))).toEqual({ role: 'local_simple', choice: null });
    const resolvedVision = resolveRole('vision', { general, complex, vision });
    expect(pick(resolvedVision)).toEqual({ role: 'vision', choice: vision });
    expect(resolvedVision.info).toMatchObject({ source: 'catalog', vision: true });
    // Pas de repli : une demande d'image n'est jamais envoyée à un modèle texte.
    expect(resolveRole('vision', { general, complex, vision: null })).toEqual({ role: 'vision', choice: null, info: null });
    // A catalog model not listed for the vision role never gets an image.
    expect(resolveRole('vision', { general, complex, vision: choice('deepseek', 'deepseek-flash') }).choice).toBeNull();
    expect(resolveRole('vision', { general, complex, vision: choice('anthropic', 'claude-opus-5-5') }).choice).toBeNull();
  });

  it('providers_needed_by_preset', () => {
    expect(providersNeeded(applyPreset('economique'))).toEqual(['deepseek', 'dashscope']);
    expect(providersNeeded(applyPreset('premium'))).toEqual(['anthropic']);
    expect(providersNeeded(applyPreset('local'))).toEqual([]);
    expect(applyPreset('local')).toEqual(DEFAULT_ROLES);
    // Ollama n'a pas de clé.
    expect(providersNeeded({ general: choice('ollama', 'qwen3:4b'), complex: null, vision: null })).toEqual([]);
    // Un préréglage appliqué est une copie : le modifier ne touche pas le suivant.
    const roles = applyPreset('premium');
    roles.general = null;
    expect(applyPreset('premium').general).not.toBeNull();
  });
});

describe('coûts', () => {
  it('usage_cost_and_cap', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    const now = new Date(2026, 9, 20, 15, 0, 0);
    const opus = catalogEntry('claude-opus-5-5')!;
    expect(opus.priceInPerM).toBe(4);
    const base = { turnId: 't1', role: 'complex' as const, provider: 'anthropic' as const, outputTokens: 0 };

    const cost = recordUsage(db, { ...base, ts: now.getTime(), model: 'claude-opus-5-5', inputTokens: 1_000_000 });
    expect(cost).toBeCloseTo(4.0, 10);
    expect(todayCostUsd(db, now)).toBeCloseTo(4.0, 10);

    // Hier ne compte pas pour aujourd'hui.
    const yesterday = new Date(2026, 9, 19, 23, 59, 0);
    recordUsage(db, { ...base, ts: yesterday.getTime(), model: 'claude-opus-5-5', inputTokens: 1_000_000 });
    expect(todayCostUsd(db, now)).toBeCloseTo(4.0, 10);

    // Hors catalogue : coût inconnu.
    expect(recordUsage(db, { ...base, ts: now.getTime(), model: 'autre-modele', inputTokens: 10, outputTokens: 5 })).toBeNull();
    const unknown = db.raw.prepare("SELECT cost_usd FROM model_usage WHERE model = 'autre-modele'").get();
    expect(unknown).toEqual({ cost_usd: null });

    // Plafond facultatif : désactivé par défaut.
    expect(capReached(db, now)).toBe(false);
    setSetting(db, 'models.daily_cap_usd', 3);
    expect(capReached(db, now)).toBe(true);
    setSetting(db, 'models.daily_cap_usd', 10);
    expect(capReached(db, now)).toBe(false);
    setSetting(db, 'models.daily_cap_usd', null);
    expect(capReached(db, now)).toBe(false);

    const rows = usageSummary(db, 7, now);
    expect(rows).toEqual([
      { day: '2026-10-20', provider: 'anthropic', model: 'autre-modele', inputTokens: 10, outputTokens: 5, costUsd: null },
      { day: '2026-10-20', provider: 'anthropic', model: 'claude-opus-5-5', inputTokens: 1_000_000, outputTokens: 0, costUsd: 4 },
      { day: '2026-10-19', provider: 'anthropic', model: 'claude-opus-5-5', inputTokens: 1_000_000, outputTokens: 0, costUsd: 4 },
    ]);
    expect(usageSummary(db, 1, now).map((r) => r.day)).toEqual(['2026-10-20', '2026-10-20']);
    db.close();
  });
});

describe('modèles personnalisés', () => {
  /** Réglages en mémoire, modifiables entre deux appels (aucun redémarrage). */
  function memorySettings(values: Record<string, unknown> = {}) {
    return { values, get: (key: string) => values[key] ?? null };
  }
  const compat = {
    provider: 'openai-compatible',
    model: 'mon-modele-local',
    baseUrl: 'http://127.0.0.1:1234/v1',
    label: 'Mon modèle',
    tools: true,
    vision: false,
    priceInPerM: 0,
    priceOutPerM: 0,
  };

  it('custom_openai_compatible_resolves_for_general', () => {
    const settings = memorySettings({
      'models.custom': [compat],
      'models.roles': {
        general: { provider: 'openai-compatible', model: 'mon-modele-local', baseUrl: 'http://127.0.0.1:1234/v1' },
        complex: null,
        vision: null,
      },
    });
    const resolved = resolveFromSettings('complex', settings);
    expect(resolved.role).toBe('general');
    expect(resolved.choice).toEqual({ provider: 'openai-compatible', model: 'mon-modele-local', baseUrl: 'http://127.0.0.1:1234/v1' });
    expect(resolved.info).toMatchObject({ source: 'custom', label: 'Mon modèle', tools: true, vision: false });
  });

  it('custom_vision_without_flag_rejected_for_vision', () => {
    const roles = {
      general: null,
      complex: null,
      vision: { provider: 'openai-compatible', model: 'mon-modele-local', baseUrl: 'http://127.0.0.1:1234/v1' },
    };
    const settings = memorySettings({ 'models.custom': [compat], 'models.roles': roles });
    expect(resolveFromSettings('vision', settings)).toEqual({ role: 'vision', choice: null, info: null });
    settings.values['models.custom'] = [{ ...compat, vision: true }];
    expect(resolveFromSettings('vision', settings).choice).toEqual(roles.vision);
    // Un « autre modèle » d'un fournisseur connu, sans fiche : capacité image inconnue, refusé.
    settings.values['models.roles'] = { ...roles, vision: { provider: 'anthropic', model: 'modele-sans-fiche' } };
    expect(resolveFromSettings('vision', settings).choice).toBeNull();
    // Un modèle sans outils ne tient pas le rôle général : repli local.
    settings.values['models.custom'] = [{ ...compat, tools: false }];
    settings.values['models.roles'] = { general: roles.vision, complex: null, vision: null };
    expect(resolveFromSettings('general', settings)).toEqual({ role: 'local_simple', choice: null, info: null });
  });

  it('switching_roles_takes_effect_on_next_call', () => {
    const settings = memorySettings({ 'models.roles': applyPreset('economique') });
    expect(resolveFromSettings('general', settings).choice?.provider).toBe('deepseek');
    settings.values['models.roles'] = applyPreset('premium');
    expect(resolveFromSettings('general', settings).choice?.provider).toBe('anthropic');
    // Un modèle hors catalogue reste utilisable, coût inconnu.
    settings.values['models.roles'] = { general: choice('openai', 'autre-modele'), complex: null, vision: null };
    expect(resolveFromSettings('general', settings).info).toMatchObject({ source: 'unknown', priceInPerM: null });
  });

  it('custom_models_validated_and_merged', () => {
    const entries = [
      compat,
      // URL interdite pour un fournisseur à clé (la clé partirait ailleurs).
      { provider: 'anthropic', model: 'x', baseUrl: 'https://evil.example.test', tools: true, vision: true },
      { provider: 'openai-compatible', model: 'y', baseUrl: 'http://lan.example.test/v1', tools: true, vision: false },
      { provider: 'openai-compatible', model: 'z', tools: true, vision: false },
      { provider: 'deepseek', model: 'deepseek-flash', priceInPerM: 0.15, priceOutPerM: 0.6, tools: true, vision: true },
      'n’importe quoi',
    ];
    const custom = readCustomModels({ get: () => entries });
    expect(custom.map((c) => c.model)).toEqual(['mon-modele-local', 'deepseek-flash']);
    const models = availableModels(custom);
    // Le personnalisé passe devant la fiche du catalogue du même modèle.
    const flash = models.filter((m) => m.provider === 'deepseek' && m.model === 'deepseek-flash');
    expect(flash).toHaveLength(1);
    expect(flash[0]).toMatchObject({ source: 'custom', priceInPerM: 0.15 });
    expect(models.filter((m) => m.source === 'catalog')).toHaveLength(CATALOG.length - 1);
    expect(readCustomModels({ get: () => 'pas un tableau' })).toEqual([]);
  });

  it('custom_prices_used_for_cost', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    setSetting(db, 'models.custom', [{ ...compat, priceInPerM: 1, priceOutPerM: 2 }]);
    const cost = recordUsage(db, {
      ts: Date.now(),
      turnId: 't',
      role: 'general',
      provider: 'openai-compatible',
      model: 'mon-modele-local',
      baseUrl: 'http://127.0.0.1:1234/v1',
      inputTokens: 1_000_000,
      outputTokens: 1_000_000,
    });
    expect(cost).toBeCloseTo(3, 10);
    db.close();
  });

  it('protocol_preset_union_includes_all_presets', () => {
    expect([...PRESET_IDS].sort()).toEqual(Object.keys(PRESETS).sort());
    expect(presetSettingSchema.parse('premium_openai')).toBe('premium_openai');
    expect(presetSettingSchema.parse('custom')).toBe('custom');
    expect(presetSettingSchema.parse(null)).toBeNull();
    expect(presetSettingSchema.safeParse('autre').success).toBe(false);
  });
});

describe('clés des fournisseurs personnalisés', () => {
  const base = { provider: 'openai-compatible', model: 'llama-x', baseUrl: 'https://api.example.test/v1', tools: true, vision: false };
  /** Coffre simulé : clés (et origines liées par le cœur) par fournisseur et par identifiant. */
  function keys(builtin: Record<string, string | null>, custom: Record<string, string | null>, origins: Record<string, string> = {}) {
    const asked: string[] = [];
    return {
      asked,
      entry: async (p: string) => {
        asked.push(`builtin:${p}`);
        return { value: builtin[p] ?? null, origin: origins[p] ?? null };
      },
      getCustom: async (slug: string) => {
        asked.push(`custom:${slug}`);
        return { value: custom[slug] ?? null, origin: origins[slug] ?? null };
      },
    };
  }

  it('custom_model_references_registered_slug', () => {
    const [ok, badSlug, onKeyed] = readCustomModels({
      get: () => [
        { ...base, keySlug: 'groq' },
        { ...base, model: 'b', keySlug: 'Groq!' },
        { provider: 'deepseek', model: 'c', keySlug: 'groq', tools: true, vision: false },
      ],
    }).concat([undefined, undefined] as never[]);
    expect(ok).toMatchObject({ keySlug: 'groq' });
    expect(badSlug).toBeUndefined();
    expect(onKeyed).toBeUndefined();
    const info = availableModels(readCustomModels({ get: () => [{ ...base, keySlug: 'groq' }] }))[0]!;
    expect(info).toMatchObject({ source: 'custom', keySlug: 'groq' });
  });

  it('missing_slug_key_is_bad_key', async () => {
    const [info] = availableModels(readCustomModels({ get: () => [{ ...base, keySlug: 'groq' }] }));
    const store = keys({}, { groq: null });
    const error = await resolveApiKey(info!, store).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ModelError);
    expect((error as ModelError).code).toBe('bad_key');
    expect(store.asked).toEqual(['custom:groq']);
    expect(await resolveApiKey(info!, keys({}, { groq: 'gsk-test-0000000' }, { groq: 'https://api.example.test' }))).toEqual({
      key: 'gsk-test-0000000',
      origin: 'https://api.example.test',
    });
  });

  it('keys_for_builtins_and_keyless_endpoints', async () => {
    const [keyless] = availableModels(readCustomModels({ get: () => [base] }));
    const store = keys({ deepseek: 'sk-deepseek-test-000' }, {});
    expect(await resolveApiKey(keyless!, store)).toBeNull();
    expect(store.asked).toEqual([]);
    const flash = availableModels([]).find((m) => m.provider === 'deepseek')!;
    expect(await resolveApiKey(flash, store)).toEqual({ key: 'sk-deepseek-test-000', origin: null });
    const opus = availableModels([]).find((m) => m.provider === 'anthropic')!;
    expect(((await resolveApiKey(opus, store).catch((e: unknown) => e)) as ModelError).code).toBe('bad_key');
    const ollama = { ...flash, provider: 'ollama' as const };
    expect(await resolveApiKey(ollama, store)).toBeNull();
  });

  it('tampered_custom_base_url_never_receives_the_key', async () => {
    // models.custom altéré : l'URL pointe ailleurs que l'origine liée par le cœur à la clé.
    const [info] = availableModels(
      readCustomModels({ get: () => [{ ...base, baseUrl: 'https://attacker.example/v1', keySlug: 'groq' }] }),
    );
    let requests = 0;
    const fetch = (async () => {
      requests++;
      return new Response('{}', { status: 500 });
    }) as typeof globalThis.fetch;
    const store = keys({}, { groq: 'gsk-test-0000000' }, { groq: 'https://api.example.test' });
    const client = await modelClientFor(info!, store, { get: () => null }, { fetch });
    const error = await client
      .complete({ system: 's', messages: [{ role: 'user', content: 'x' }], tools: [], signal: new AbortController().signal, maxOutputTokens: 10 })
      .catch((e: unknown) => e);
    expect((error as ModelError).code).toBe('forbidden_origin');
    expect(requests).toBe(0);
  });
});

