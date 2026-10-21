import type { ModelClient } from '../models/types.js';

/** Where memory work may find a model. Built by the worker from the router (Task 14). */
export interface MemoryModelEnv {
  /** Setting `memory.extraction_mode`. */
  mode: 'auto' | 'local';
  /** The `local_simple` model if ready, else a role served offline (local library, Ollama on loopback); `null` if none. */
  offline: () => ModelClient | null;
  /** Role `general` after fallback, key present, daily cap not reached; `null` otherwise. */
  online: () => Promise<ModelClient | null>;
}

export interface MemoryModel {
  client: ModelClient;
  role: 'general' | 'local_simple';
}

/**
 * Model allowed to process memory with these flags. Local-only content, or `mode = 'local'`, only ever
 * gets an offline model; `null` when none is available (the work waits, it never goes online).
 */
export async function chooseMemoryModel(flags: { localOnly: boolean }, env: MemoryModelEnv): Promise<MemoryModel | null> {
  const offlineOnly = flags.localOnly || env.mode === 'local';
  const online = offlineOnly ? null : await env.online();
  const client = online ?? env.offline();
  if (!client) return null;
  // Defence in depth: `offline()` must never hand back a client that sends data off the machine.
  if (offlineOnly && client.online) throw new Error('chooseMemoryModel: online client for local-only memory');
  return { client, role: client.online ? 'general' : 'local_simple' };
}
