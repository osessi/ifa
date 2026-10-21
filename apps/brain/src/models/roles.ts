import { presetSettingSchema, type PresetSetting } from '@ifa/protocol';
import type { ProviderId } from '../secrets/providers.js';
import type { SettingsReader } from '../tools/types.js';
import { PRESETS, catalogEntry, type PresetId } from './catalog.js';
import { modelInfo, readCustomModels, roleChoiceSchema, type CustomModel } from './custom.js';
import type { CloudRole, ModelInfo, Role, RoleChoice, RolesConfig } from './types.js';

export type { PresetSetting };

/** Aucun fournisseur imposé : l'utilisateur choisit à la première ouverture des réglages. */
export const DEFAULT_ROLES: Readonly<RolesConfig> = Object.freeze({ general: null, complex: null, vision: null });

const CLOUD_ROLES: readonly CloudRole[] = ['general', 'complex', 'vision'];

/** Réglage `models.roles`, lu case par case : une case absente ou invalide vaut `null`. */
export function readRolesConfig(settings: SettingsReader): RolesConfig {
  const value = settings.get('models.roles');
  const roles: RolesConfig = { ...DEFAULT_ROLES };
  if (!value || typeof value !== 'object' || Array.isArray(value)) return roles;
  for (const role of CLOUD_ROLES) {
    const parsed = roleChoiceSchema.safeParse((value as Record<string, unknown>)[role]);
    if (parsed.success) roles[role] = parsed.data;
  }
  return roles;
}

export interface ResolvedRole {
  role: Role;
  choice: RoleChoice | null;
  /** Fiche du modèle choisi (`null` avec `choice: null`). */
  info: ModelInfo | null;
}

/**
 * Modèle d'un rôle, avec repli : `complex` → `general` → `local_simple` ; `general` →
 * `local_simple`. `vision` n'a pas de repli (`choice: null`) : une image n'est jamais envoyée
 * à un modèle sans capacité image déclarée. Un modèle sans outils ne tient ni `general` ni
 * `complex`. `local_simple` : modèle local par palier, hors de ce réglage.
 */
export function resolveRole(role: Role, roles: RolesConfig, custom: CustomModel[] = []): ResolvedRole {
  const eligible = (slot: CloudRole): ResolvedRole | null => {
    const choice = roles[slot];
    const info = choice ? modelInfo(choice, custom) : null;
    if (!choice || !info) return null;
    if (slot === 'vision' ? !visionCapable(info) : !info.tools) return null;
    return { role: slot, choice, info };
  };
  const none = (r: Role): ResolvedRole => ({ role: r, choice: null, info: null });
  switch (role) {
    case 'vision':
      return eligible('vision') ?? none('vision');
    case 'complex':
      return eligible('complex') ?? resolveRole('general', roles, custom);
    case 'general':
      return eligible('general') ?? none('local_simple');
    case 'local_simple':
      return none('local_simple');
  }
}

/**
 * May this model receive images? A catalog model must declare image input and be listed for the
 * `vision` role; a custom model must carry its `vision` flag; other and local models never.
 */
export function visionCapable(info: ModelInfo): boolean {
  if (info.source === 'catalog') return info.vision && (catalogEntry(info.model, info.provider)?.roles.includes('vision') ?? false);
  return info.source === 'custom' && info.vision;
}

/** Résolution d'après les réglages du moment : un changement de rôle vaut dès l'appel suivant. */
export function resolveFromSettings(role: Role, settings: SettingsReader): ResolvedRole {
  return resolveRole(role, readRolesConfig(settings), readCustomModels(settings));
}

/** Fournisseurs dont la clé est requise par ces rôles, dans l'ordre des rôles ; sans clé exclus. */
export function providersNeeded(roles: RolesConfig): ProviderId[] {
  const needed: ProviderId[] = [];
  for (const role of CLOUD_ROLES) {
    const provider = roles[role]?.provider;
    if (provider && provider !== 'ollama' && provider !== 'openai-compatible' && provider !== 'local' && !needed.includes(provider)) {
      needed.push(provider);
    }
  }
  return needed;
}

/** Rôles d'un préréglage (copie neuve), lus dans le catalogue. */
export function applyPreset(id: PresetId): RolesConfig {
  const roles: RolesConfig = { ...DEFAULT_ROLES };
  for (const role of CLOUD_ROLES) {
    const modelId = PRESETS[id][role];
    if (modelId === undefined) continue;
    const entry = catalogEntry(modelId);
    if (!entry) throw new Error(`préréglage ${id} : modèle absent du catalogue`);
    roles[role] = { provider: entry.provider, model: entry.id };
  }
  return roles;
}

/** Réglage `models.preset` (union du protocole) ; invalide : `null`. */
export function readPreset(settings: SettingsReader): PresetSetting {
  const parsed = presetSettingSchema.safeParse(settings.get('models.preset'));
  return parsed.success ? parsed.data : null;
}
