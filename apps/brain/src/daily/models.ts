import { localReady, modelOnline, usableRoles, type LocalModel, type ModelClients } from '../agent/router.js';
import type { Db } from '../db/open.js';
import { readCustomModels } from '../models/custom.js';
import { readRolesConfig, resolveRole } from '../models/roles.js';
import type { ModelClient, ModelInfo, Role } from '../models/types.js';
import { capReached } from '../models/usage.js';
import type { SettingsReader } from '../tools/types.js';

/** The classifier of a recap batch, with what `recordUsage` needs. */
export interface TriageModel {
  client: ModelClient;
  role: Role;
  /** `null`: the tiered local model. */
  info: ModelInfo | null;
}

export interface TriageModelDeps {
  db: Db;
  settings: SettingsReader;
  clients: Pick<ModelClients, 'get'>;
  local: LocalModel | null;
  localModelPresent?: (id: string) => boolean;
  now: () => Date;
}

/**
 * Model for one policy group of the recap triage. Local-only items: the local model or nothing. Otherwise the
 * owner's `general` role (key present, daily cap not reached), falling back to the local model.
 */
export async function pickTriageModel(o: { localOnly: boolean }, deps: TriageModelDeps): Promise<TriageModel | null> {
  const local: TriageModel | null = localReady(deps.local) ? { client: deps.local, role: 'local_simple', info: null } : null;
  if (o.localOnly) return local;
  const custom = readCustomModels(deps.settings);
  const { roles } = usableRoles(
    {
      local: deps.local,
      roles: readRolesConfig(deps.settings),
      custom,
      // A missing key makes `clients.get` throw below: the local model takes over.
      keyPresent: () => true,
      online: (info) => modelOnline(info, deps.settings),
      localModelPresent: deps.localModelPresent ?? (() => false),
      capReached: capReached(deps.db, deps.now()),
      classify: () => Promise.reject(new Error('no classifier')),
    },
    { offlineOnly: false },
  );
  const resolved = resolveRole('general', roles, custom);
  if (resolved.role === 'general' && resolved.info) {
    try {
      return { client: await deps.clients.get(resolved.info), role: 'general', info: resolved.info };
    } catch {
      // Key gone, local library model missing: local.
    }
  }
  return local;
}
