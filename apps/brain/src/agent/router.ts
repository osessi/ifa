import { createHash } from 'node:crypto';
import type { LocalModelState, RouteReason } from '@ifa/protocol';
import { createCloudModel, type CloudModelConfig } from '../models/cloud.js';
import { catalogEntry } from '../models/catalog.js';
import { modelInfo, readCustomModels, resolveApiKey, type CustomModel, type KeySource } from '../models/custom.js';
import { OLLAMA_DEFAULT_BASE_URL, baseUrlFor, isLoopback } from '../models/providers.js';
import { readRolesConfig, resolveRole } from '../models/roles.js';
import type { ModelClient, ModelInfo, ProviderId, Role, RoleChoice, RolesConfig } from '../models/types.js';
import type { SettingsReader } from '../tools/types.js';
import { AGENT_ERRORS_FR } from './prompts.fr.js';

export type { RouteReason };

/** Modèle local tel que le routeur le voit (`LocalLlama`). */
export interface LocalModel extends ModelClient {
  state(): LocalModelState;
}

/** Fichier présent (chargé ou chargeable) : `loading` compte, le chargement est déjà en cours. */
export const localReady = (local: LocalModel | null): local is LocalModel =>
  local !== null && (local.state() === 'ready' || local.state() === 'loading');

/** Clé d'un fournisseur intégré, ou d'un fournisseur personnalisé (`custom:<slug>`). */
export type KeyRef = ProviderId | `custom:${string}`;

/** Clé requise par ce modèle ; `null` : aucune (Ollama, point d'accès sans clé, modèle local). */
export function keyRefOf(info: ModelInfo): KeyRef | null {
  if (info.provider === 'ollama' || info.provider === 'local') return null;
  if (info.provider === 'openai-compatible') return info.keySlug === undefined ? null : `custom:${info.keySlug}`;
  return info.provider;
}

/** Faux si rien ne quitte la machine : modèle local, Ollama ou point d'accès sur la boucle locale. */
export function modelOnline(info: ModelInfo, settings?: SettingsReader): boolean {
  if (info.provider === 'local') return false;
  if (info.provider === 'ollama') {
    return !isLoopback((settings && baseUrlFor('ollama', settings)) ?? OLLAMA_DEFAULT_BASE_URL);
  }
  if (info.provider === 'openai-compatible') return !(info.baseUrl && isLoopback(info.baseUrl));
  return true;
}

export type VisionReady = { ok: true; choice: RoleChoice } | { ok: false; code: 'no_vision_model' | 'model_without_vision' | 'no_key' };

/**
 * Can the `vision` role receive a screen image? A catalog model must be listed for that role
 * (image input and tool calls checked by the catalog), a custom model must carry its `vision`
 * flag; anything else (other model, local library model) never receives an image.
 */
export function visionReady(settings: SettingsReader, keyPresent: (ref: KeyRef) => boolean): VisionReady {
  const choice = readRolesConfig(settings).vision;
  if (!choice) return { ok: false, code: 'no_vision_model' };
  const info = modelInfo(choice, readCustomModels(settings));
  if (!info) return { ok: false, code: 'no_vision_model' };
  const capable =
    info.source === 'catalog'
      ? (catalogEntry(info.model, info.provider)?.roles.includes('vision') ?? false)
      : info.source === 'custom' && info.vision;
  if (!capable) return { ok: false, code: 'model_without_vision' };
  const ref = keyRefOf(info);
  if (ref !== null && !keyPresent(ref)) return { ok: false, code: 'no_key' };
  return { ok: true, choice };
}

export interface RouteInput {
  localOnly: boolean;
  needsVision: boolean;
}

export interface RouteEnv {
  local: LocalModel | null;
  roles: RolesConfig;
  /** Modèles personnalisés (`models.custom`), pour les fiches des rôles. */
  custom?: CustomModel[];
  /** Clé présente ; un rôle dont la clé manque compte comme non configuré. */
  keyPresent: (ref: KeyRef) => boolean;
  /** Défaut : `modelOnline(info)` (Ollama à son adresse par défaut). */
  online?: (info: ModelInfo) => boolean;
  /** Modèle de la bibliothèque locale présent (rôle tenu par `provider: 'local'`) ; défaut : non. */
  localModelPresent?: (id: string) => boolean;
  capReached: boolean;
  classify: () => Promise<'simple' | 'general' | 'complex'>;
}

export interface RouteResult {
  role: Role;
  /** `null` : modèle local par palier (`local_simple`). */
  choice: RoleChoice | null;
  reason: RouteReason;
}

export type RouteErrorCode = 'no_model' | 'no_vision_model';

export class RouteError extends Error {
  constructor(
    readonly code: RouteErrorCode,
    message: string,
  ) {
    super(message);
    this.name = 'RouteError';
  }
}

type Slot = 'general' | 'complex' | 'vision';

/**
 * Rôles réellement utilisables : fiche connue, clé présente, modèle local présent ; plafond
 * atteint → seuls les rôles hors ligne restent (ils ne coûtent rien). `capped` : au moins un
 * rôle retiré par le seul plafond.
 */
export function usableRoles(env: RouteEnv, opts: { offlineOnly: boolean }): { roles: RolesConfig; capped: boolean } {
  const online = env.online ?? ((info: ModelInfo) => modelOnline(info));
  const roles: RolesConfig = { general: null, complex: null, vision: null };
  let capped = false;
  for (const slot of ['general', 'complex', 'vision'] as const satisfies readonly Slot[]) {
    const choice = env.roles[slot];
    const info = choice ? modelInfo(choice, env.custom ?? []) : null;
    if (!choice || !info) continue;
    const ref = keyRefOf(info);
    if (ref !== null && !env.keyPresent(ref)) continue;
    if (info.provider === 'local' && !(env.localModelPresent?.(info.model) ?? false)) continue;
    if (online(info)) {
      if (opts.offlineOnly) continue;
      if (env.capReached) {
        capped = true;
        continue;
      }
    }
    roles[slot] = choice;
  }
  return { roles, capped };
}

/**
 * Rôle et modèle d'une demande. Ordre : image → `vision` (jamais de repli vers un modèle texte) ;
 * données réservées au local → modèle local (ou rôle hors ligne) ; aucun rôle en ligne utilisable
 * ou plafond atteint → local ; sinon classifieur local, avec le repli `complex → general →
 * local_simple` ; local demandé mais absent → `general`, sinon `no_model`. Jamais d'attente : sans
 * modèle, l'erreur part tout de suite.
 */
export async function route(input: RouteInput, env: RouteEnv): Promise<RouteResult> {
  const custom = env.custom ?? [];
  const hasLocal = localReady(env.local);

  if (input.needsVision) {
    const { roles } = usableRoles(env, { offlineOnly: input.localOnly });
    const resolved = resolveRole('vision', roles, custom);
    if (!resolved.choice) throw new RouteError('no_vision_model', AGENT_ERRORS_FR.no_vision_model);
    return { role: 'vision', choice: resolved.choice, reason: 'vision' };
  }

  if (input.localOnly) {
    if (hasLocal) return { role: 'local_simple', choice: null, reason: 'local_only' };
    const { roles } = usableRoles(env, { offlineOnly: true });
    for (const slot of ['general', 'complex'] as const) {
      const choice = roles[slot];
      if (choice) return { role: slot, choice, reason: 'local_only' };
    }
    throw new RouteError('no_model', AGENT_ERRORS_FR.no_model_local_only);
  }

  const { roles, capped } = usableRoles(env, { offlineOnly: false });
  const finish = (requested: Role, reason: RouteReason): RouteResult => {
    const resolved = resolveRole(requested, roles, custom);
    if (resolved.role !== 'local_simple') {
      return { role: resolved.role, choice: resolved.choice, reason: resolved.role === requested ? reason : 'fallback' };
    }
    if (hasLocal) return { role: 'local_simple', choice: null, reason: requested === 'local_simple' ? reason : 'fallback' };
    // Local demandé sans modèle local prêt : `general` s'il existe (à défaut `complex`), sinon
    // aucun modèle (plafond atteint : message dédié).
    for (const slot of ['general', 'complex'] as const) {
      const resolved = resolveRole(slot, roles, custom);
      if (resolved.choice) return { role: resolved.role, choice: resolved.choice, reason: 'no_local' };
    }
    throw new RouteError('no_model', capped ? AGENT_ERRORS_FR.cap_reached : AGENT_ERRORS_FR.no_model);
  };

  if (!roles.general && !roles.complex) return finish('local_simple', capped ? 'cap' : 'no_cloud');
  if (!hasLocal) return finish('general', 'no_local');

  let classified: 'simple' | 'general' | 'complex';
  try {
    classified = await env.classify();
  } catch {
    return finish('general', 'classifier_failed');
  }
  return finish(classified === 'simple' ? 'local_simple' : classified, 'classified');
}

/** Rôle suivant de la chaîne de repli d'un rôle en ligne en échec (`vision` : aucun). */
export function nextInChain(role: Role): Role | null {
  return role === 'complex' ? 'general' : role === 'general' ? 'local_simple' : null;
}

export interface ModelClientsDeps {
  keys: KeySource;
  settings: SettingsReader;
  /** Construction d'un client en ligne (tests : faux modèle) ; défaut `createCloudModel`. */
  create?: (cfg: CloudModelConfig) => ModelClient;
  fetch?: typeof fetch;
  /** Modèle de la bibliothèque locale tenant un rôle (`provider: 'local'`). */
  localFor?: (modelId: string) => ModelClient | null;
}

interface CachedClient {
  client: ModelClient;
  /** Empreinte de la clé et de son origine : une clé changée reconstruit le client. */
  keyDigest: string;
}

/**
 * Clients des modèles des rôles, construits par `createCloudModel` à partir du choix et de la
 * clé (`SecretStore`), gardés par fournisseur + modèle (+ point d'accès). Reconstruits quand la
 * clé change (`secrets.changed` vide le cache du `SecretStore`, la clé relue diffère) ou quand
 * `models.roles` / `models.custom` change.
 */
export class ModelClients {
  private readonly cache = new Map<string, CachedClient>();
  private settingsDigest: string | null = null;

  constructor(private readonly deps: ModelClientsDeps) {}

  async get(info: ModelInfo): Promise<ModelClient> {
    this.dropIfSettingsChanged();
    if (info.provider === 'local') {
      const client = this.deps.localFor?.(info.model) ?? null;
      if (!client) throw new RouteError('no_model', AGENT_ERRORS_FR.no_model);
      return client;
    }
    const resolved = await resolveApiKey(info, this.deps.keys);
    const keyDigest = digest(`${resolved?.key ?? ''}\u0000${resolved?.origin ?? ''}`);
    const id = `${info.provider}\u0000${info.model}\u0000${info.baseUrl ?? ''}\u0000${info.keySlug ?? ''}`;
    const cached = this.cache.get(id);
    if (cached && cached.keyDigest === keyDigest) return cached.client;
    const baseUrl = info.provider === 'openai-compatible' ? info.baseUrl : baseUrlFor(info.provider, this.deps.settings);
    const cfg: CloudModelConfig = {
      provider: info.provider,
      modelId: info.model,
      apiKey: resolved?.key ?? null,
      keyOrigin: resolved?.origin ?? null,
      ...(baseUrl !== undefined ? { baseUrl } : {}),
    };
    const client = this.deps.create
      ? this.deps.create(cfg)
      : createCloudModel(cfg, this.deps.fetch ? { fetch: this.deps.fetch } : {});
    this.cache.set(id, { client, keyDigest });
    return client;
  }

  /** Tout reconstruire au prochain appel. */
  invalidate(): void {
    this.cache.clear();
  }

  private dropIfSettingsChanged(): void {
    const current = digest(
      JSON.stringify([this.deps.settings.get('models.roles'), this.deps.settings.get('models.custom'), this.deps.settings.get('models.ollama.base_url')]),
    );
    if (this.settingsDigest !== null && this.settingsDigest !== current) this.cache.clear();
    this.settingsDigest = current;
  }
}

const digest = (s: string) => createHash('sha256').update(s).digest('hex');
