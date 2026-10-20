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
  resolveRole,
} from '../src/models/roles.js';
import type { RolesConfig } from '../src/models/types.js';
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
    expect(Object.keys(PRESETS).sort()).toEqual(['economique', 'local', 'premium', 'premium_openai']);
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
    expect(readPreset({ get: () => null })).toBeNull();
    expect(readPreset({ get: () => 'economique' })).toBe('economique');
    expect(readPreset({ get: () => 'custom' })).toBe('custom');
    expect(readPreset({ get: () => 'toString' })).toBeNull();
  });

  it('role_fallbacks', () => {
    const general = choice('deepseek', 'g');
    const complex = choice('anthropic', 'c');
    const vision = choice('dashscope', 'v');
    expect(resolveRole('complex', { general, complex, vision })).toEqual({ role: 'complex', choice: complex });
    expect(resolveRole('complex', { general, complex: null, vision })).toEqual({ role: 'general', choice: general });
    expect(resolveRole('complex', DEFAULT_ROLES)).toEqual({ role: 'local_simple', choice: null });
    expect(resolveRole('general', DEFAULT_ROLES)).toEqual({ role: 'local_simple', choice: null });
    expect(resolveRole('general', { general, complex, vision })).toEqual({ role: 'general', choice: general });
    expect(resolveRole('local_simple', { general, complex, vision })).toEqual({ role: 'local_simple', choice: null });
    expect(resolveRole('vision', { general, complex, vision })).toEqual({ role: 'vision', choice: vision });
    // Pas de repli : une demande d'image n'est jamais envoyée à un modèle texte.
    expect(resolveRole('vision', { general, complex, vision: null })).toEqual({ role: 'vision', choice: null });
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
