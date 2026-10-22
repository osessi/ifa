import { z } from 'zod';
import { tierIdSchema, type HardwareInfo, type Residency, type TierId } from '@ifa/protocol';
import { gpuBackend } from '../../platform.js';
import type { SettingsReader } from '../../tools/types.js';
// Pinned revisions, SHA-256 and sizes: the `group: "llm"` entries of `scripts/models.json`,
// shared with `scripts/fetch-models.mjs --llm` (bundled into the package).
import modelsJson from '../../../../../scripts/models.json' with { type: 'json' };

export type { Residency, TierId };

/**
 * Tableau unique des paliers et des modèles locaux recommandés : aucun modèle local ailleurs
 * dans le cerveau (un test de garde le vérifie). Les fichiers vivent dans `<modelsDir>/llm/`.
 */
export type ActiveTierId = 'cpu-s' | 'cpu-m' | 'metal-s' | 'metal-m' | 'metal-l';
export const ACTIVE_TIERS: readonly ActiveTierId[] = ['cpu-s', 'cpu-m', 'metal-s', 'metal-m', 'metal-l'];

const pinnedSchema = z.object({
  models: z.array(
    z.object({
      id: z.string().regex(/^[a-z0-9][a-z0-9._-]{0,63}$/),
      group: z.literal('llm'),
      label: z.string().min(1),
      tier: z.array(tierIdSchema),
      repo: z.string(),
      revision: z.string().regex(/^[0-9a-f]{40}$/),
      file: z.string().regex(/^[A-Za-z0-9._-]+\.gguf$/),
      sha256: z.string().regex(/^[0-9a-f]{64}$/),
      sizeBytes: z.number().int().positive(),
      license: z.literal('Apache-2.0'),
    }),
  ),
});

export interface LocalModelEntry {
  /** Identifiant dans la bibliothèque (réglages, rôles). */
  id: string;
  label: string;
  repo: string;
  /** Commit Hugging Face épinglé. */
  revision: string;
  file: string;
  sha256: string;
  sizeBytes: number;
  license: 'Apache-2.0';
  quant: 'Q4_K_M';
  /** Mémoire minimale conseillée pour le charger, en Go. */
  minRamGb: number;
}

/** Mémoire minimale conseillée, par modèle recommandé. */
const MIN_RAM_GB: Record<string, number> = {
  'qwen3-1.7b-q4km': 4,
  'qwen3-4b-instruct-2507-q4km': 8,
  'qwen3-8b-q4km': 16,
};

const pinned = pinnedSchema.parse({
  models: (modelsJson as { group?: string }[]).filter((m) => m.group === 'llm'),
});

/** Modèles recommandés de la bibliothèque (Qwen3, Apache-2.0), du plus léger au plus lourd. */
export const LOCAL_MODELS: readonly LocalModelEntry[] = pinned.models.map((m) => {
  const minRamGb = MIN_RAM_GB[m.id];
  if (minRamGb === undefined) throw new Error(`modèle local sans mémoire minimale : ${m.id}`);
  return {
    id: m.id,
    label: m.label,
    repo: m.repo,
    revision: m.revision,
    file: m.file,
    sha256: m.sha256,
    sizeBytes: m.sizeBytes,
    license: m.license,
    quant: 'Q4_K_M',
    minRamGb,
  };
});

export interface TierSpec {
  /** Modèle recommandé (`LOCAL_MODELS`). */
  model: string;
  /** On the GPU: Metal (native Apple Silicon only) or Vulkan (`gpuBackend`). */
  gpu: boolean;
  contextSize: number;
  /** Palier plus bas en profil `ultralight`. */
  lighter: ActiveTierId | null;
  /**
   * Paliers détectés auxquels ce palier est proposé (banc d'essai : précision < 85 % sur le
   * palier détecté et ≥ 85 % sur celui-ci). Jamais appliqué sans l'utilisateur.
   */
  suggestedFor?: readonly ActiveTierId[];
}

/**
 * | palier    | condition                         | modèle                         | GPU   | contexte |
 * |-----------|-----------------------------------|--------------------------------|-------|----------|
 * | `cpu-s`   | pas de Metal (Mac Intel, PC)      | Qwen3-1.7B Q4_K_M (≈ 1,1 Go)   | non   | 4 096    |
 * | `cpu-m`   | jamais détecté : choix ou suggéré | Qwen3-4B-Instruct-2507 (2,5 Go)| non   | 4 096    |
 * | `metal-s` | Metal, RAM < 16 Go                | Qwen3-1.7B Q4_K_M              | Metal | 4 096    |
 * | `metal-m` | Metal, 16 ≤ RAM < 32 Go           | Qwen3-4B-Instruct-2507 Q4_K_M  | Metal | 8 192    |
 * | `metal-l` | Metal, RAM ≥ 32 Go                | Qwen3-8B Q4_K_M (≈ 5,0 Go)     | Metal | 8 192    |
 * | `cuda-*`, `vulkan-*` | réservés (étape 11)    | —                              | —     | —        |
 *
 * Vulkan (Windows, Linux, `gpuBackend`) uses the GPU tiers too, by video memory: < 6 GB `metal-s`, < 8 GB `metal-m`,
 * else `metal-l`, never above what the RAM rule allows.
 */
export const TIERS: Readonly<Record<ActiveTierId, TierSpec>> = {
  'cpu-s': { model: 'qwen3-1.7b-q4km', gpu: false, contextSize: 4096, lighter: null },
  'cpu-m': { model: 'qwen3-4b-instruct-2507-q4km', gpu: false, contextSize: 4096, lighter: 'cpu-s' },
  'metal-s': { model: 'qwen3-1.7b-q4km', gpu: true, contextSize: 4096, lighter: null },
  'metal-m': { model: 'qwen3-4b-instruct-2507-q4km', gpu: true, contextSize: 8192, lighter: 'metal-s' },
  'metal-l': { model: 'qwen3-8b-q4km', gpu: true, contextSize: 8192, lighter: 'metal-m' },
};

/** Délai d'inactivité avant déchargement d'un modèle chargé à la demande. */
export const ON_DEMAND_IDLE_MS = 120_000;

export const isActiveTier = (id: unknown): id is ActiveTierId => ACTIVE_TIERS.includes(id as ActiveTierId);

/** Modèle recommandé d'un palier. */
export function localModelFor(tier: ActiveTierId): LocalModelEntry {
  const entry = LOCAL_MODELS.find((m) => m.id === TIERS[tier].model);
  if (!entry) throw new Error(`palier ${tier} sans modèle`);
  return entry;
}

export const localModelById = (id: string): LocalModelEntry | undefined => LOCAL_MODELS.find((m) => m.id === id);

/** Metal n'est utilisable que par un Node arm64 natif : jamais sous Rosetta (x86_64). */
export const metalUsable = (hw: HardwareInfo): boolean => hw.gpu === 'metal' && hw.arch === 'aarch64';

export type ResourceProfile = 'auto' | 'reactive' | 'ultralight';

export interface TierPrefs {
  profile: ResourceProfile;
  override: TierId | null;
}

export interface TierSelection {
  tier: ActiveTierId;
  /** Palier détecté d'après le matériel seul (avant profil et choix de l'utilisateur). */
  detectedTier: ActiveTierId;
  residency: Residency;
  reason: string;
}

function detect(hw: HardwareInfo): { tier: ActiveTierId; reason: string } {
  if (hw.gpu === 'cuda') {
    return { tier: 'cpu-s', reason: `GPU ${hw.gpu} réservé (étape 11) : processeur seul` };
  }
  if (hw.gpu === 'vulkan') {
    if (gpuBackend(hw) !== 'vulkan') return { tier: 'cpu-s', reason: 'GPU Vulkan avec moins de 4 Go de mémoire vidéo : processeur seul' };
    const size = Math.min(hw.ramGb < 16 ? 0 : hw.ramGb < 32 ? 1 : 2, hw.vramGb! < 6 ? 0 : hw.vramGb! < 8 ? 1 : 2);
    return { tier: (['metal-s', 'metal-m', 'metal-l'] as const)[size]!, reason: `GPU Vulkan, ${hw.vramGb} Go de mémoire vidéo, ${hw.ramGb} Go` };
  }
  if (hw.gpu === 'metal' && !metalUsable(hw)) {
    return { tier: 'cpu-s', reason: 'Metal exige un processus Apple Silicon natif (pas Rosetta) : processeur seul' };
  }
  if (metalUsable(hw)) {
    if (hw.ramGb < 16) return { tier: 'metal-s', reason: `Apple Silicon, ${hw.ramGb} Go` };
    if (hw.ramGb < 32) return { tier: 'metal-m', reason: `Apple Silicon, ${hw.ramGb} Go` };
    return { tier: 'metal-l', reason: `Apple Silicon, ${hw.ramGb} Go` };
  }
  return { tier: 'cpu-s', reason: 'sans accélération graphique : processeur seul' };
}

/**
 * Palier et résidence du modèle local. Pure. `auto` = `ultralight` sous 16 Go ou sur batterie,
 * sinon `reactive`. `reactive` : palier détecté, modèle résident. `ultralight` : un palier plus
 * bas, chargé à la demande et déchargé après 120 s d'inactivité. Le choix de l'utilisateur
 * (`override`) gagne sur la détection mais suit la résidence du profil ; un palier réservé, ou
 * un palier GPU sans GPU utilisable (`gpuBackend`), est ignoré.
 */
export function selectTier(hw: HardwareInfo, prefs: TierPrefs): TierSelection {
  const detected = detect(hw);
  const profile = prefs.profile === 'auto' ? (hw.ramGb < 16 || hw.onBattery ? 'ultralight' : 'reactive') : prefs.profile;
  const residency: Residency = profile === 'ultralight' ? 'on_demand' : 'resident';
  const override = prefs.override;
  if (isActiveTier(override) && (!TIERS[override].gpu || gpuBackend(hw) !== false)) {
    return { tier: override, detectedTier: detected.tier, residency, reason: `palier choisi (${override})` };
  }
  const ignored = override !== null ? ` ; choix ${override} indisponible sur cette machine` : '';
  const tier = profile === 'ultralight' ? (TIERS[detected.tier].lighter ?? detected.tier) : detected.tier;
  const mode = profile === 'ultralight' ? 'ultraléger' : 'réactif';
  return { tier, detectedTier: detected.tier, residency, reason: `${detected.reason} ; profil ${mode}${ignored}` };
}

/** Fils d'exécution : `min(6, max(2, cœurs physiques - 1))` sur processeur ; 2 sur le GPU. */
export function threadsFor(tier: ActiveTierId, hw: HardwareInfo): number {
  if (TIERS[tier].gpu) return 2;
  return Math.min(6, Math.max(2, hw.physicalCores - 1));
}

/**
 * Palier à proposer dans les réglages : le réglage `models.local.suggested_tier` (banc d'essai
 * ou à la main), sinon un palier du tableau dont `suggestedFor` contient le palier courant.
 * Jamais celui déjà utilisé.
 */
export function suggestedTierFor(current: ActiveTierId, setting: TierId | null): ActiveTierId | null {
  if (setting !== null) return isActiveTier(setting) && setting !== current ? setting : null;
  return ACTIVE_TIERS.find((t) => t !== current && TIERS[t].suggestedFor?.includes(current)) ?? null;
}

export interface LocalPrefs extends TierPrefs {
  enabled: boolean;
  suggestedTier: TierId | null;
  /** Modèle de la bibliothèque choisi pour `local_simple` (`null` : celui du palier). */
  modelId: string | null;
}

export const LOCAL_MODEL_ID_RE = /^[a-z0-9][a-z0-9._-]{0,127}$/;

/**
 * Réglages `resources.profile` (défaut `auto`), `models.local.tier_override` (défaut `null`),
 * `models.local.enabled` (défaut vrai), `models.local.suggested_tier` et `models.local.model`.
 */
export function readLocalPrefs(settings: SettingsReader): LocalPrefs {
  const profile = z.enum(['auto', 'reactive', 'ultralight']).safeParse(settings.get('resources.profile'));
  const override = tierIdSchema.safeParse(settings.get('models.local.tier_override'));
  const suggested = tierIdSchema.safeParse(settings.get('models.local.suggested_tier'));
  const modelId = z.string().regex(LOCAL_MODEL_ID_RE).safeParse(settings.get('models.local.model'));
  return {
    profile: profile.success ? profile.data : 'auto',
    override: override.success ? override.data : null,
    enabled: settings.get('models.local.enabled') !== false,
    suggestedTier: suggested.success ? suggested.data : null,
    modelId: modelId.success ? modelId.data : null,
  };
}

export interface LibraryModel extends LocalModelEntry {
  tiers: ActiveTierId[];
  /** Modèle du palier choisi pour cette machine. */
  recommended: boolean;
  /** Tient dans la mémoire de cette machine. */
  fits: boolean;
}

/** Modèles recommandés, annotés pour ce matériel (le modèle du palier choisi en premier). */
export function libraryFor(hw: HardwareInfo, prefs: TierPrefs): LibraryModel[] {
  const { tier } = selectTier(hw, prefs);
  const chosen = TIERS[tier].model;
  return LOCAL_MODELS.map((m) => ({
    ...m,
    tiers: ACTIVE_TIERS.filter((t) => TIERS[t].model === m.id),
    recommended: m.id === chosen,
    fits: hw.ramGb >= m.minRamGb,
  })).sort((a, b) => Number(b.recommended) - Number(a.recommended));
}
