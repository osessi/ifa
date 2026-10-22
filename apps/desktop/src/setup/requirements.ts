/** What a preset needs during setup: provider keys and local downloads, read from the brain's data. */
import { VOICE_PACK_DOWNLOAD_ID, type PresetId } from '@ifa/protocol';
import type { LibraryInfo } from '../agent/LocalLibrary';
import { keyFields, rolesForPreset, type Catalog, type KeyedProvider, type RoleChoice, type RolesConfig } from '../agent/modelSettingsLogic';

/** Keyed providers of these roles, in role order. */
export const providersOf = (roles: RolesConfig): KeyedProvider[] => keyFields(roles, []).flatMap((f) => (f.kind === 'builtin' ? [f.provider] : []));

/** Keyed providers of the preset's roles, in role order; never hard-coded here. */
export function requiredProviders(catalog: Catalog, preset: PresetId): KeyedProvider[] {
  const roles = rolesForPreset(catalog, preset);
  return roles ? providersOf(roles) : [];
}

/** Longest model name typed (the brain's `models.roles` limit). */
export const MODEL_NAME_MAX = 200;

/** « Personnalisé »: one model of a keyed provider for every text role, the image role kept
 *  (a typed model's vision is unknown), or `null` when the name is empty or too long. */
export function customRoles(provider: KeyedProvider, model: string, vision: RoleChoice | null): RolesConfig | null {
  const name = model.trim();
  if (!name || name.length > MODEL_NAME_MAX) return null;
  const choice = { provider, model: name };
  return { general: choice, complex: choice, vision };
}

export interface SetupDownload {
  /** Library model id, or `VOICE_PACK_DOWNLOAD_ID`. */
  id: string;
  /** The preset cannot work without it (`local`: the local LLM serves every role). */
  required: boolean;
}

/** Downloads to offer: the tier's local LLM, the voice pack unless skipped, the embedding model. */
export function recommendedDownloads(lib: LibraryInfo, preset: PresetId | 'custom', voiceSkipped: boolean): SetupDownload[] {
  const pick = (group: 'llm' | 'embedding') =>
    lib.models.find((m) => m.source === 'recommended' && m.recommended && (m.group ?? 'llm') === group);
  const llm = pick('llm');
  const embedding = pick('embedding');
  const out: SetupDownload[] = [];
  if (llm && !llm.installed) out.push({ id: llm.id, required: preset === 'local' });
  if (!voiceSkipped) out.push({ id: VOICE_PACK_DOWNLOAD_ID, required: false });
  if (embedding && !embedding.installed) out.push({ id: embedding.id, required: false });
  return out;
}
