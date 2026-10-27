import type { PresetId } from '@ifa/protocol';
import type { CatalogProvider, CloudRole } from './types.js';

export type { PresetId };

/**
 * Catalogue unique des modèles en ligne : aucun identifiant de modèle ni prix ailleurs dans le
 * cerveau (routeur, coûts, interface et préréglages lisent ce tableau ; un test de garde le
 * vérifie). Un modèle absent reste utilisable (« autre modèle »), avec un coût inconnu.
 */
export interface CatalogEntry {
  /** Identifiant d'API, tel qu'envoyé au fournisseur. */
  id: string;
  provider: CatalogProvider;
  label: string;
  roles: CloudRole[];
  /** Accepte des images en entrée. */
  vision: boolean;
  /**
   * Dollars par million de jetons ; `null` : prix non confirmé (coût affiché « inconnu »). Tous
   * les jetons d'entrée sont comptés au prix de base : majorant tant qu'aucune écriture de cache
   * payante n'est demandée (le cerveau ne pose pas de `cache_control` Anthropic ; les caches
   * automatiques d'OpenAI, DeepSeek et Qwen ne facturent pas l'écriture, la lecture coûte moins).
   */
  priceInPerM: number | null;
  priceOutPerM: number | null;
  /** Date de vérification de l'identifiant et du prix sur la documentation du fournisseur. */
  verifiedAt: string;
}

export const CATALOG: readonly CatalogEntry[] = [
  // DeepSeek — https://api-docs.deepseek.com/quick_start/pricing/ (« Models & Pricing »),
  // consulté le 2026-10-20. `deepseek-flash` est servi par DeepSeek-V4.1-Flash-1017 (l'ancien
  // `deepseek-v4-flash` est accepté mais retiré) ; `deepseek-v4-pro` par DeepSeek-V4-Pro-0813.
  // Tarif double aux heures de pointe (01:00-04:00 et 06:00-10:00 UTC, lun.-ven.) : on retient
  // le tarif de pointe, entrée hors cache (majorant ; hors pointe : 0,15/0,60 et 0,66/1,98).
  // V4.1 Flash 1017 also holds complex tasks: Artificial Analysis ranks it above V4 Pro 0813, for
  // less (owner's benchmark study, 2026-10-27); V4 Pro stays listed as a choice.
  {
    id: 'deepseek-flash',
    provider: 'deepseek',
    label: 'DeepSeek V4.1 Flash',
    roles: ['general', 'complex'],
    // Not used for images: the vision role goes to Qwen (owner ruling, step 4).
    vision: false,
    priceInPerM: 0.3,
    priceOutPerM: 1.2,
    verifiedAt: '2026-10-20',
  },
  {
    id: 'deepseek-v4-pro',
    provider: 'deepseek',
    label: 'DeepSeek V4 Pro',
    roles: ['general', 'complex'],
    vision: false,
    priceInPerM: 1.32,
    priceOutPerM: 3.96,
    verifiedAt: '2026-10-20',
  },
  // Qwen (Alibaba Cloud Model Studio, point d'accès compatible OpenAI, international) —
  // https://www.alibabacloud.com/help/en/model-studio/vision-model (« start with qwen3.7-plus…
  // switch to qwen3.7-flash to reduce costs », appel de fonctions pris en charge) et
  // https://www.alibabacloud.com/help/en/model-studio/model-pricing (International), consultés le
  // 2026-10-20. Prix par tranche d'entrée : on retient 0<jetons≤32K (0,03/0,13) ; 32K-256K :
  // 0,10/0,40 ; 256K-1M : 0,20/0,80. qwen3-vl-plus est écarté : pas d'appel de fonctions en
  // région Singapour (international) d'après sa fiche.
  {
    id: 'qwen3.7-flash',
    provider: 'dashscope',
    label: 'Qwen 3.7 Flash (images)',
    roles: ['general', 'vision'],
    vision: true,
    priceInPerM: 0.03,
    priceOutPerM: 0.13,
    verifiedAt: '2026-10-20',
  },
  {
    id: 'qwen3.7-plus',
    provider: 'dashscope',
    label: 'Qwen 3.7 Plus (images)',
    roles: ['general', 'complex', 'vision'],
    vision: true,
    // International, 0<jetons≤256K (256K-1M : 1,2/4,8), hors remise temporaire.
    priceInPerM: 0.4,
    priceOutPerM: 1.6,
    verifiedAt: '2026-10-20',
  },
  // Anthropic — https://platform.claude.com/docs/en/about-claude/pricing et
  // https://platform.claude.com/docs/en/about-claude/models/overview, consultés le 2026-10-20.
  // Tous acceptent les images. Haiku 5.5 : tarif des requêtes ≤ 100 000 jetons (au-delà 0,50/2,50).
  {
    id: 'claude-opus-5-5',
    provider: 'anthropic',
    label: 'Claude Opus 5.5',
    roles: ['complex'],
    vision: true,
    priceInPerM: 4,
    priceOutPerM: 20,
    verifiedAt: '2026-10-20',
  },
  {
    id: 'claude-sonnet-5-5',
    provider: 'anthropic',
    label: 'Claude Sonnet 5.5',
    roles: ['general', 'complex', 'vision'],
    vision: true,
    priceInPerM: 2,
    priceOutPerM: 10,
    verifiedAt: '2026-10-20',
  },
  {
    id: 'claude-haiku-5-5',
    provider: 'anthropic',
    label: 'Claude Haiku 5.5',
    roles: ['general'],
    vision: true,
    priceInPerM: 0.1,
    priceOutPerM: 0.5,
    verifiedAt: '2026-10-20',
  },
  // OpenAI — https://developers.openai.com/api/docs/pricing (contexte court ≤ 272K) et
  // https://developers.openai.com/api/docs/models (« All latest OpenAI models support text and
  // image input », appel de fonctions), consultés le 2026-10-20.
  {
    id: 'gpt-6-luna',
    provider: 'openai',
    label: 'GPT-6 Luna',
    roles: ['general'],
    vision: true,
    priceInPerM: 0.1,
    priceOutPerM: 0.5,
    verifiedAt: '2026-10-20',
  },
  {
    id: 'gpt-6.1-sol',
    provider: 'openai',
    label: 'GPT-6.1 Sol',
    roles: ['general', 'complex', 'vision'],
    vision: true,
    priceInPerM: 2,
    priceOutPerM: 10,
    verifiedAt: '2026-10-20',
  },
  // OpenRouter — https://openrouter.ai/api/v1/models, read on 2026-10-27: one key for every model.
  // DeepSeek: peak-hour price kept (upper bound; off-peak 0.15/0.60). It reads images, but the
  // vision role goes to Haiku (owner's choice). Haiku: price of requests ≤ 100,000 tokens.
  {
    id: 'deepseek/deepseek-v4.1-flash-1017',
    provider: 'openrouter',
    label: 'DeepSeek V4.1 Flash',
    roles: ['general', 'complex'],
    vision: true,
    priceInPerM: 0.3,
    priceOutPerM: 1.2,
    verifiedAt: '2026-10-27',
  },
  {
    id: 'anthropic/claude-haiku-5.5',
    provider: 'openrouter',
    label: 'Claude Haiku 5.5',
    roles: ['general', 'complex', 'vision'],
    vision: true,
    priceInPerM: 0.1,
    priceOutPerM: 0.5,
    verifiedAt: '2026-10-27',
  },
];

/** Préréglage : identifiant du catalogue par rôle ; un rôle absent n'est pas configuré. */
export type Preset = Partial<Record<CloudRole, string>>;

/**
 * `local` : 100 % local (aucun rôle en ligne). `premium_openai` : variante OpenAI de `premium`
 * proposée dans l'interface. `local_simple` reste toujours le modèle local par palier.
 */
export const PRESETS: Readonly<Record<PresetId, Readonly<Preset>>> = {
  // The recommended setup (owner's benchmark study): one OpenRouter key for every role.
  openrouter: { general: 'deepseek/deepseek-v4.1-flash-1017', complex: 'anthropic/claude-haiku-5.5', vision: 'anthropic/claude-haiku-5.5' },
  economique: { general: 'deepseek-flash', complex: 'deepseek-flash', vision: 'qwen3.7-flash' },
  premium: { general: 'claude-sonnet-5-5', complex: 'claude-opus-5-5', vision: 'claude-sonnet-5-5' },
  premium_openai: { general: 'gpt-6.1-sol', complex: 'gpt-6.1-sol', vision: 'gpt-6.1-sol' },
  local: {},
};

/** Entrée du catalogue ; avec `provider`, seulement chez ce fournisseur. */
export function catalogEntry(id: string, provider?: string): CatalogEntry | undefined {
  return CATALOG.find((e) => e.id === id && (provider === undefined || e.provider === provider));
}
