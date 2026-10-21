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
 * Model for one policy group of the recap triage. Local-only items: the tiered local model, else an owner's role that
 * stays on the machine (`general`, then `complex`: Ollama or an endpoint on the loopback, a library model), else
 * nothing — as the agent routes a local-only turn. Otherwise the owner's `general` role (key present, daily cap not
 * reached), falling back to the local model.
 */
export async function pickTriageModel(o: { localOnly: boolean }, deps: TriageModelDeps): Promise<TriageModel | null> {
  const local: TriageModel | null = localReady(deps.local) ? { client: deps.local, role: 'local_simple', info: null } : null;
  if (o.localOnly && local) return local;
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
    { offlineOnly: o.localOnly },
  );
  for (const role of o.localOnly ? (['general', 'complex'] as const) : (['general'] as const)) {
    const resolved = resolveRole(role, roles, custom);
    if (resolved.role !== role || !resolved.info) continue;
    // Checked again: nothing local-only ever reaches a model that leaves the machine.
    if (o.localOnly && modelOnline(resolved.info, deps.settings)) continue;
    try {
      return { client: await deps.clients.get(resolved.info), role, info: resolved.info };
    } catch {
      // Key gone, local library model missing: next, then local.
    }
  }
  return local;
}
