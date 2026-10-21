import { z } from 'zod';
import { CUSTOM_PROVIDER_SLUG_RE, PROVIDER_IDS, type ProviderId } from '../secrets/providers.js';
import type { SettingsReader } from '../tools/types.js';
import { CATALOG, catalogEntry } from './catalog.js';
import { createCloudModel, type CloudModelDeps } from './cloud.js';
import { baseUrlFor, isAllowedBaseUrl } from './providers.js';
import type { SecretEntry } from '../secrets/store.js';
import { LOCAL_MODEL_ID_RE } from './local/tiers.js';
import { ModelError, type ModelClient, type ModelInfo, type RoleChoice } from './types.js';

/**
 * Modèles définis par l'utilisateur (réglage `models.custom`) : n'importe quel modèle d'un
 * fournisseur de la liste, ou d'un point d'accès compatible OpenAI. Fusionnés avec les fiches
 * du catalogue (recommandations) ; relus à chaque appel, un changement vaut au prochain appel.
 */
export const CUSTOM_MODELS_KEY = 'models.custom';
const MAX_CUSTOM_MODELS = 100;

const providerSchema = z.enum([...PROVIDER_IDS, 'ollama', 'openai-compatible']);
/** Un rôle peut aussi être tenu par un modèle de la bibliothèque locale. */
const roleProviderSchema = z.enum([...PROVIDER_IDS, 'ollama', 'openai-compatible', 'local']);
const priceSchema = z.number().finite().nonnegative().nullable();

/**
 * Une URL n'est permise que pour `openai-compatible` (et obligatoire) : sur un fournisseur à
 * clé, elle enverrait la clé ailleurs. https, ou http sur la boucle locale.
 */
function checkBaseUrl(value: { provider: string; baseUrl?: string }, ctx: z.RefinementCtx): void {
  if (value.provider === 'openai-compatible') {
    if (!value.baseUrl || !isAllowedBaseUrl(value.baseUrl)) {
      ctx.addIssue({ code: 'custom', path: ['baseUrl'], message: 'https, ou http sur la boucle locale' });
    }
  } else if (value.baseUrl !== undefined) {
    ctx.addIssue({ code: 'custom', path: ['baseUrl'], message: 'URL réservée aux points d’accès compatibles OpenAI' });
  }
}

export const roleChoiceSchema = z
  .object({ provider: roleProviderSchema, model: z.string().trim().min(1).max(200), baseUrl: z.string().max(500).optional() })
  .superRefine((value, ctx) => {
    checkBaseUrl(value, ctx);
    if (value.provider === 'local' && !LOCAL_MODEL_ID_RE.test(value.model)) {
      ctx.addIssue({ code: 'custom', path: ['model'], message: 'identifiant de modèle local invalide' });
    }
  });

export const customModelSchema = z
  .object({
    provider: providerSchema,
    model: z.string().trim().min(1).max(200),
    label: z.string().trim().min(1).max(100).optional(),
    baseUrl: z.string().max(500).optional(),
    /** Fournisseur personnalisé enregistré dans l'interface, dont la clé est demandée au cœur. */
    keySlug: z.string().regex(CUSTOM_PROVIDER_SLUG_RE).optional(),
    priceInPerM: priceSchema.optional(),
    priceOutPerM: priceSchema.optional(),
    tools: z.boolean(),
    vision: z.boolean(),
  })
  .superRefine((value, ctx) => {
    checkBaseUrl(value, ctx);
    if (value.keySlug !== undefined && value.provider !== 'openai-compatible') {
      ctx.addIssue({ code: 'custom', path: ['keySlug'], message: 'clé personnalisée réservée aux points d’accès compatibles OpenAI' });
    }
  });

export type CustomModel = z.infer<typeof customModelSchema>;

/** Réglage `models.custom` : les entrées invalides sont ignorées une à une. */
export function readCustomModels(settings: SettingsReader): CustomModel[] {
  const value = settings.get(CUSTOM_MODELS_KEY);
  if (!Array.isArray(value)) return [];
  const models: CustomModel[] = [];
  for (const item of value.slice(0, MAX_CUSTOM_MODELS)) {
    const parsed = customModelSchema.safeParse(item);
    if (parsed.success) models.push(parsed.data);
  }
  return models;
}

const sameModel = (a: { provider: string; model: string; baseUrl?: string }, b: typeof a) =>
  a.provider === b.provider && a.model === b.model && (a.provider !== 'openai-compatible' || a.baseUrl === b.baseUrl);

const fromCustom = (c: CustomModel): ModelInfo => ({
  provider: c.provider,
  model: c.model,
  label: c.label ?? c.model,
  ...(c.baseUrl !== undefined ? { baseUrl: c.baseUrl } : {}),
  ...(c.keySlug !== undefined ? { keySlug: c.keySlug } : {}),
  tools: c.tools,
  vision: c.vision,
  priceInPerM: c.priceInPerM ?? null,
  priceOutPerM: c.priceOutPerM ?? null,
  source: 'custom',
});

/** Modèles proposés : personnalisés d'abord, puis les fiches du catalogue qu'ils ne remplacent pas. */
export function availableModels(custom: CustomModel[]): ModelInfo[] {
  const own = custom.map(fromCustom);
  const catalog = CATALOG.filter((e) => !own.some((m) => sameModel(m, { provider: e.provider, model: e.id }))).map(
    (e): ModelInfo => ({
      provider: e.provider,
      model: e.id,
      label: e.label,
      tools: true,
      vision: e.vision,
      priceInPerM: e.priceInPerM,
      priceOutPerM: e.priceOutPerM,
      source: 'catalog',
    }),
  );
  return [...own, ...catalog];
}

/**
 * May this model receive images? A catalog model must declare image input and be listed for the
 * `vision` role; a custom model must carry its `vision` flag; other and local models never.
 */
export function visionCapable(info: ModelInfo): boolean {
  if (info.source === 'catalog') return info.vision && (catalogEntry(info.model, info.provider)?.roles.includes('vision') ?? false);
  return info.source === 'custom' && info.vision;
}

/**
 * Fiche d'un choix : modèle personnalisé, sinon catalogue, sinon « autre modèle » sans fiche
 * (outils supposés, image non : une image n'est jamais envoyée sans capacité déclarée ; coût
 * inconnu). Un point d'accès compatible OpenAI sans fiche n'est pas utilisable.
 */
export function modelInfo(choice: RoleChoice, custom: CustomModel[]): ModelInfo | null {
  if (choice.provider === 'local') {
    // Modèle de la bibliothèque locale : texte seul ; sa présence est vérifiée à la construction du client.
    return {
      provider: 'local',
      model: choice.model,
      label: choice.model,
      tools: true,
      vision: false,
      priceInPerM: 0,
      priceOutPerM: 0,
      source: 'local',
    };
  }
  const known = availableModels(custom).find((m) => sameModel(m, choice));
  if (known) return known;
  if (choice.provider === 'openai-compatible') return null;
  return {
    provider: choice.provider,
    model: choice.model,
    label: choice.model,
    tools: true,
    vision: false,
    priceInPerM: null,
    priceOutPerM: null,
    source: 'unknown',
  };
}

/** Accès aux clés (`SecretStore`). */
export interface KeySource {
  entry(provider: ProviderId): Promise<SecretEntry>;
  getCustom(slug: string): Promise<SecretEntry>;
}

/** Clé à utiliser et origine à laquelle le cœur la lie (`null` : URL fixe du fournisseur). */
export interface ResolvedKey {
  key: string;
  origin: string | null;
}

/**
 * Clé à utiliser pour ce modèle : celle du fournisseur intégré, ou celle du fournisseur
 * personnalisé `keySlug` ; `null` pour Ollama et les points d'accès sans clé. Clé requise
 * absente : `ModelError('bad_key')`.
 */
export async function resolveApiKey(info: ModelInfo, keys: KeySource): Promise<ResolvedKey | null> {
  if (info.provider === 'ollama' || info.provider === 'local') return null;
  if (info.provider === 'openai-compatible') {
    if (info.keySlug === undefined) return null;
    const { value, origin } = await keys.getCustom(info.keySlug);
    if (value === null) throw new ModelError('bad_key', `aucune clé pour le fournisseur ${info.keySlug}`);
    return { key: value, origin };
  }
  const { value, origin } = await keys.entry(info.provider);
  if (value === null) throw new ModelError('bad_key', `aucune clé pour ${info.provider}`);
  return { key: value, origin };
}

/**
 * Client du modèle `info`, avec sa clé et l'origine liée par le cœur : une URL qui ne
 * correspond pas à cette origine (réglage altéré) est refusée avant tout envoi.
 */
export async function modelClientFor(
  info: ModelInfo,
  keys: KeySource,
  settings: SettingsReader,
  deps: CloudModelDeps & { local?: (modelId: string) => ModelClient | null } = {},
): Promise<ModelClient> {
  if (info.provider === 'local') {
    const client = deps.local?.(info.model) ?? null;
    if (!client) throw new ModelError('provider', 'modèle local absent de la bibliothèque');
    return client;
  }
  const resolved = await resolveApiKey(info, keys);
  const baseUrl = info.provider === 'openai-compatible' ? info.baseUrl : baseUrlFor(info.provider, settings);
  return createCloudModel(
    {
      provider: info.provider,
      modelId: info.model,
      apiKey: resolved?.key ?? null,
      keyOrigin: resolved?.origin ?? null,
      vision: visionCapable(info),
      ...(baseUrl !== undefined ? { baseUrl } : {}),
    },
    deps,
  );
}
