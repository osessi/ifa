import { z } from 'zod';
import { PROVIDER_IDS, type ProviderId } from '../secrets/providers.js';
import type { SettingsReader } from '../tools/types.js';
import { PRESETS, catalogEntry, type PresetId } from './catalog.js';
import type { CloudRole, Role, RoleChoice, RolesConfig } from './types.js';

/** Aucun fournisseur imposé : l'utilisateur choisit à la première ouverture des réglages. */
export const DEFAULT_ROLES: Readonly<RolesConfig> = Object.freeze({ general: null, complex: null, vision: null });

const CLOUD_ROLES: readonly CloudRole[] = ['general', 'complex', 'vision'];

const roleChoice = z
  .object({ provider: z.enum([...PROVIDER_IDS, 'ollama']), model: z.string().min(1).max(200) })
  .nullable();
const rolesSchema = z.object({ general: roleChoice, complex: roleChoice, vision: roleChoice });

/** Réglage `models.roles` ; absent ou invalide : `DEFAULT_ROLES`. */
export function readRolesConfig(settings: SettingsReader): RolesConfig {
  const parsed = rolesSchema.safeParse(settings.get('models.roles'));
  return parsed.success ? parsed.data : { ...DEFAULT_ROLES };
}

/**
 * Modèle d'un rôle, avec repli : `complex` → `general` → `local_simple` ; `general` →
 * `local_simple`. `vision` n'a pas de repli (`choice: null`) : une image n'est jamais envoyée
 * à un modèle texte. `local_simple` : modèle local par palier, hors de ce réglage.
 */
export function resolveRole(role: Role, roles: RolesConfig): { role: Role; choice: RoleChoice | null } {
  switch (role) {
    case 'vision':
      return { role, choice: roles.vision };
    case 'complex':
      if (roles.complex) return { role, choice: roles.complex };
      return resolveRole('general', roles);
    case 'general':
      if (roles.general) return { role, choice: roles.general };
      return { role: 'local_simple', choice: null };
    case 'local_simple':
      return { role, choice: null };
  }
}

/** Fournisseurs dont la clé est requise par ces rôles, dans l'ordre des rôles ; Ollama exclu. */
export function providersNeeded(roles: RolesConfig): ProviderId[] {
  const needed: ProviderId[] = [];
  for (const role of CLOUD_ROLES) {
    const provider = roles[role]?.provider;
    if (provider && provider !== 'ollama' && !needed.includes(provider)) needed.push(provider);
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

/** Réglage `models.preset` : préréglage appliqué, `custom` (rôles modifiés) ou `null` (aucun choix). */
export type PresetSetting = PresetId | 'custom' | null;

export function readPreset(settings: SettingsReader): PresetSetting {
  const value = settings.get('models.preset');
  return typeof value === 'string' && (value === 'custom' || Object.hasOwn(PRESETS, value))
    ? (value as PresetSetting)
    : null;
}
