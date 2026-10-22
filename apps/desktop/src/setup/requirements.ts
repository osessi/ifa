/** What a preset needs during setup: provider keys and local downloads, read from the brain's data. */
import { VOICE_PACK_DOWNLOAD_ID, type PresetId } from '@ifa/protocol';
import type { LibraryInfo } from '../agent/LocalLibrary';
import { keyFields, rolesForPreset, type Catalog, type KeyedProvider } from '../agent/modelSettingsLogic';

/** Keyed providers of the preset's roles, in role order; never hard-coded here. */
export function requiredProviders(catalog: Catalog, preset: PresetId): KeyedProvider[] {
  const roles = rolesForPreset(catalog, preset);
  if (!roles) return [];
  return keyFields(roles, []).flatMap((f) => (f.kind === 'builtin' ? [f.provider] : []));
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
