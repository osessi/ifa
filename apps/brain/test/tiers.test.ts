import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import type { HardwareInfo } from '@ifa/protocol';
import {
  ACTIVE_TIERS,
  LOCAL_MODELS,
  TIERS,
  libraryFor,
  localModelFor,
  readLocalPrefs,
  selectTier,
  suggestedTierFor,
  threadsFor,
  type TierId,
} from '../src/models/local/tiers.js';

const intel = (ramGb: number, over: Partial<HardwareInfo> = {}): HardwareInfo => ({
  os: 'macos',
  arch: 'x86_64',
  appleSilicon: false,
  ramGb,
  physicalCores: 4,
  gpu: 'none',
  vramGb: null,
  onBattery: false,
  cpuBrand: 'Intel(R) Core(TM) i7',
  ...over,
});

const apple = (ramGb: number, over: Partial<HardwareInfo> = {}): HardwareInfo => ({
  os: 'macos',
  arch: 'aarch64',
  appleSilicon: true,
  ramGb,
  physicalCores: 8,
  gpu: 'metal',
  vramGb: null,
  onBattery: false,
  cpuBrand: 'Apple M2',
  ...over,
});

const auto = { profile: 'auto', override: null } as const;
const pick = (hw: HardwareInfo, prefs: Parameters<typeof selectTier>[1] = auto) => {
  const { tier, residency } = selectTier(hw, prefs);
  return { tier, residency };
};

type PinnedLlm = { id: string; group?: string; tier: string[]; repo: string; revision: string; file: string; sha256: string; sizeBytes: number; license: string };
const pinned = {
  models: (JSON.parse(readFileSync(new URL('../../../scripts/models.json', import.meta.url), 'utf8')) as PinnedLlm[]).filter(
    (m) => m.group === 'llm',
  ),
};

describe('paliers', () => {
  it('tiers_select_by_hardware', () => {
    expect(pick(intel(16))).toEqual({ tier: 'cpu-s', residency: 'resident' });
    // auto → ultralight sous 16 Go : un palier plus bas n'existe pas, chargé à la demande.
    expect(pick(apple(8))).toEqual({ tier: 'metal-s', residency: 'on_demand' });
    expect(pick(apple(16))).toEqual({ tier: 'metal-m', residency: 'resident' });
    expect(pick(apple(24))).toEqual({ tier: 'metal-m', residency: 'resident' });
    expect(pick(apple(32))).toEqual({ tier: 'metal-l', residency: 'resident' });
    expect(pick(apple(64))).toEqual({ tier: 'metal-l', residency: 'resident' });
    expect(pick(apple(64, { onBattery: true }))).toEqual({ tier: 'metal-m', residency: 'on_demand' });
    // Profils explicites.
    expect(pick(apple(64), { profile: 'ultralight', override: null })).toEqual({ tier: 'metal-m', residency: 'on_demand' });
    expect(pick(apple(8), { profile: 'reactive', override: null })).toEqual({ tier: 'metal-s', residency: 'resident' });
    expect(pick(intel(8))).toEqual({ tier: 'cpu-s', residency: 'on_demand' });
    expect(selectTier(intel(16), auto).reason).toMatch(/processeur/);
  });

  it('metal_requires_native_arm64', () => {
    // Node x86_64 sous Rosetta sur un Mac Apple Silicon : pas de Metal.
    const rosetta = apple(32, { arch: 'x86_64' });
    expect(pick(rosetta)).toEqual({ tier: 'cpu-s', residency: 'resident' });
    expect(selectTier(rosetta, auto).reason).toMatch(/Rosetta|natif/);
    // Override Metal refusé sans Metal utilisable.
    expect(pick(intel(32), { profile: 'reactive', override: 'metal-l' }).tier).toBe('cpu-s');
    expect(pick(rosetta, { profile: 'reactive', override: 'metal-m' }).tier).toBe('cpu-s');
  });

  it('reserved_gpus_fall_back_to_cpu', () => {
    const hw: HardwareInfo = { ...intel(32), os: 'linux', gpu: 'cuda', vramGb: 12 };
    expect(pick(hw)).toEqual({ tier: 'cpu-s', residency: 'resident' });
    expect(selectTier(hw, auto).reason).toMatch(/étape 11/);
    // Vulkan without enough video memory: CPU only.
    const small: HardwareInfo = { ...intel(32), os: 'linux', gpu: 'vulkan', vramGb: 2 };
    expect(pick(small)).toEqual({ tier: 'cpu-s', residency: 'resident' });
    expect(pick({ ...small, vramGb: 12 })).toEqual({ tier: 'metal-l', residency: 'resident' });
    expect(pick({ ...small, vramGb: 6 })).toEqual({ tier: 'metal-m', residency: 'resident' });
  });

  it('override_wins', () => {
    expect(pick(apple(16), { profile: 'reactive', override: 'metal-l' })).toEqual({ tier: 'metal-l', residency: 'resident' });
    expect(pick(apple(16), { profile: 'ultralight', override: 'metal-l' })).toEqual({ tier: 'metal-l', residency: 'on_demand' });
    expect(pick(intel(16), { profile: 'auto', override: 'cpu-m' })).toEqual({ tier: 'cpu-m', residency: 'resident' });
    // Palier réservé : ignoré.
    expect(pick(intel(16), { profile: 'auto', override: 'cuda-m' as TierId }).tier).toBe('cpu-s');
  });

  it('cpu_m_never_detected', () => {
    for (let ram = 8; ram <= 128; ram += 4) {
      for (const onBattery of [false, true]) {
        for (const profile of ['auto', 'reactive', 'ultralight'] as const) {
          expect(selectTier(intel(ram, { onBattery }), { profile, override: null }).tier).not.toBe('cpu-m');
        }
      }
    }
  });

  it('threads_by_tier', () => {
    expect(threadsFor('cpu-s', intel(16, { physicalCores: 4 }))).toBe(3);
    expect(threadsFor('cpu-s', intel(16, { physicalCores: 2 }))).toBe(2);
    expect(threadsFor('cpu-m', intel(64, { physicalCores: 16 }))).toBe(6);
    expect(threadsFor('metal-l', apple(64, { physicalCores: 12 }))).toBe(2);
  });

  it('tier_table_complete', () => {
    expect(ACTIVE_TIERS).toEqual(['cpu-s', 'cpu-m', 'metal-s', 'metal-m', 'metal-l']);
    for (const tier of ACTIVE_TIERS) {
      const model = localModelFor(tier);
      const entry = pinned.models.find((m) => m.id === model.id);
      expect(entry, tier).toBeDefined();
      expect(entry!.tier).toContain(tier);
      expect(entry!.sha256).toMatch(/^[0-9a-f]{64}$/);
      expect(entry!.revision).toMatch(/^[0-9a-f]{40}$/);
      expect(entry!.license).toBe('Apache-2.0');
      expect(entry!.file).toMatch(/\.gguf$/);
      expect(entry!.sizeBytes).toBeGreaterThan(500_000_000);
      expect(model.repo).toBe(entry!.repo);
      expect(model.file).toBe(entry!.file);
    }
    expect(TIERS['cpu-s']).toMatchObject({ gpu: false, contextSize: 4096 });
    expect(TIERS['cpu-m']).toMatchObject({ gpu: false, contextSize: 4096 });
    expect(TIERS['metal-s']).toMatchObject({ gpu: true, contextSize: 4096 });
    expect(TIERS['metal-m']).toMatchObject({ gpu: true, contextSize: 8192 });
    expect(TIERS['metal-l']).toMatchObject({ gpu: true, contextSize: 8192 });
    expect(localModelFor('cpu-s').file).toBe('Qwen3-1.7B-Q4_K_M.gguf');
    expect(localModelFor('metal-s').file).toBe('Qwen3-1.7B-Q4_K_M.gguf');
    expect(localModelFor('cpu-m').file).toBe('Qwen3-4B-Instruct-2507-Q4_K_M.gguf');
    expect(localModelFor('metal-m').file).toBe('Qwen3-4B-Instruct-2507-Q4_K_M.gguf');
    expect(localModelFor('metal-l').file).toBe('Qwen3-8B-Q4_K_M.gguf');
    // Chaque modèle recommandé est épinglé.
    expect(LOCAL_MODELS.map((m) => m.id).sort()).toEqual(pinned.models.map((m) => m.id).sort());
  });

  it('library_filtered_by_hardware', () => {
    const small = libraryFor(intel(8), auto);
    expect(small.find((m) => m.recommended)?.id).toBe(localModelFor('cpu-s').id);
    // 8B sur 8 Go : ne tient pas en mémoire.
    expect(small.find((m) => m.id === localModelFor('metal-l').id)?.fits).toBe(false);
    const big = libraryFor(apple(64), auto);
    expect(big.find((m) => m.recommended)?.id).toBe(localModelFor('metal-l').id);
    expect(big.every((m) => m.fits)).toBe(true);
  });

  it('suggestion_is_a_setting_never_applied', () => {
    // Pas de suggestion par défaut (aucune mesure inscrite dans le tableau).
    expect(suggestedTierFor('cpu-s', null)).toBe(TIERS['cpu-m'].suggestedFor?.includes('cpu-s') ? 'cpu-m' : null);
    // Réglage écrit par le banc d'essai ou à la main : proposé, pas appliqué.
    expect(suggestedTierFor('cpu-s', 'cpu-m')).toBe('cpu-m');
    expect(suggestedTierFor('cpu-m', 'cpu-m')).toBeNull();
    expect(suggestedTierFor('cpu-s', 'cuda-m')).toBeNull();
    const prefs = readLocalPrefs({
      get: (k) =>
        ({ 'resources.profile': 'ultralight', 'models.local.tier_override': 'cpu-m', 'models.local.suggested_tier': 'cpu-m' })[k] ?? null,
    });
    expect(prefs).toEqual({ profile: 'ultralight', override: 'cpu-m', enabled: true, suggestedTier: 'cpu-m', modelId: null });
    expect(readLocalPrefs({ get: () => 42 })).toEqual({
      profile: 'auto',
      override: null,
      enabled: true,
      suggestedTier: null,
      modelId: null,
    });
    expect(readLocalPrefs({ get: (k) => (k === 'models.local.enabled' ? false : null) }).enabled).toBe(false);
  });

  it('local_models_only_in_tier_table', () => {
    const src = fileURLToPath(new URL('../src', import.meta.url));
    const files = (dir: string): string[] =>
      readdirSync(dir).flatMap((name) => {
        const path = join(dir, name);
        return statSync(path).isDirectory() ? files(path) : [path];
      });
    const allowed = join(src, 'models', 'local', 'tiers.ts');
    for (const file of files(src)) {
      if (file === allowed) continue;
      const text = readFileSync(file, 'utf8');
      for (const m of LOCAL_MODELS) {
        for (const needle of [m.id, m.file, m.repo, m.sha256]) expect(text.includes(needle), `${needle} dans ${file}`).toBe(false);
      }
    }
  });
});

describe('banc d’essai', () => {
  it('eval_cases_cover_every_tool', async () => {
    const { createRegistry } = await import('../src/tools/registry.js');
    const lines = readFileSync(new URL('../eval/commands.fr.jsonl', import.meta.url), 'utf8').split('\n').filter((l) => l.trim());
    const cases = lines.map((l) => JSON.parse(l) as { text: string; route: string; tool?: string; args?: object });
    expect(cases.length).toBeGreaterThanOrEqual(40);
    const simple = cases.filter((c) => c.route === 'simple');
    expect(simple.length).toBeGreaterThanOrEqual(20);
    expect(cases.filter((c) => c.route === 'general').length).toBeGreaterThanOrEqual(10);
    expect(cases.filter((c) => c.route === 'complex').length).toBeGreaterThanOrEqual(10);
    const base = { core: { request: async () => ({}) } as never, fetch, settings: { get: () => null }, now: () => new Date() };
    const names = createRegistry(base).names();
    for (const name of names) expect(simple.some((c) => c.tool === name), name).toBe(true);
    // Cases may also use the memory tools (screen_time…); the database is never opened here.
    const all = createRegistry({ ...base, memory: { db: {} as never, index: null, embedder: () => null, kick: () => {} } }).names();
    for (const c of simple) expect(all).toContain(c.tool);
  }, 30_000);
});
