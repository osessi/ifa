import type { SecretStore } from '../secrets/store.js';

/** Port through which the supervisor reads a module's secrets (Task 13 consumes it). */
export interface ModuleSecrets {
  get(slug: string, name: string): Promise<string | null>;
}

/** `ModuleSecrets` on the vault, through the core (values registered for log redaction). */
export function moduleSecrets(store: SecretStore): ModuleSecrets {
  return { get: async (slug, name) => (await store.getModule(slug, name)).value };
}

/**
 * The secrets of a stdio module, for its environment only (`moduleEnv`'s `secrets`), fetched at
 * spawn time. Absent ones are left out: the module reports what it misses.
 */
export async function moduleSecretEnv(
  secrets: ModuleSecrets,
  slug: string,
  names: readonly string[],
): Promise<Record<string, string>> {
  const env: Record<string, string> = {};
  for (const name of names) {
    const value = await secrets.get(slug, name);
    if (value !== null) env[name] = value;
  }
  return env;
}

/**
 * The one header of an HTTP module (`McpConnection.http`'s `auth`), asked again on each call.
 * Sent only when the configured URL's origin is the origin the core bound the secret to;
 * otherwise (or no secret) `null`.
 */
export function moduleHttpAuth(
  store: SecretStore,
  slug: string,
  auth: { header: 'Authorization' | 'X-Api-Key'; name: string; scheme: 'Bearer' | null },
  url: string,
): () => Promise<{ name: string; value: string } | null> {
  const origin = new URL(url).origin;
  return async () => {
    const entry = await store.getModule(slug, auth.name);
    if (entry.value === null || entry.origin !== origin) return null;
    return { name: auth.header, value: auth.scheme ? `${auth.scheme} ${entry.value}` : entry.value };
  };
}
