import { z } from 'zod';
import { tierIdSchema } from '@ifa/protocol';
import type { ActiveTierId } from '../../models/local/tiers.js';
// Pinned revisions, SHA-256 and sizes: the `group: "embedding"` entries of `scripts/models.json`,
// shared with `scripts/fetch-models.mjs --embedding`.
import modelsJson from '../../../../../scripts/models.json' with { type: 'json' };

/** Folder of the embedding GGUF files inside `modelsDir`. */
export const EMBEDDING_SUBDIR = 'embedding';

const entrySchema = z.object({
  id: z.string().regex(/^[a-z0-9][a-z0-9._-]{0,63}$/),
  group: z.literal('embedding'),
  label: z.string().min(1),
  tier: z.array(tierIdSchema).min(1),
  repo: z.string(),
  revision: z.string().regex(/^[0-9a-f]{40}$/),
  file: z.string().regex(/^[A-Za-z0-9._-]+\.gguf$/),
  sha256: z.string().regex(/^[0-9a-f]{64}$/),
  sizeBytes: z.number().int().positive(),
  license: z.enum(['Apache-2.0', 'MIT']),
  dim: z.number().int().positive(),
  queryPrefix: z.string(),
  documentPrefix: z.string(),
  contextSize: z.number().int().positive(),
});

export type EmbeddingModelEntry = z.infer<typeof entrySchema>;

/**
 * The only table of embedding models (Design decision 3): Granite 278M on CPU and small Apple
 * Silicon machines, Qwen3-Embedding 0.6B from 16 GB of unified memory.
 */
export const EMBEDDING_MODELS: readonly EmbeddingModelEntry[] = z
  .array(entrySchema)
  .parse((modelsJson as { group?: string }[]).filter((m) => m.group === 'embedding'));

/**
 * Model for this installation: the user's choice when it is a known id, else the one of the
 * *detected* tier (never the battery-dependent profile: vectors of two models do not mix).
 */
export function selectEmbeddingModel(detectedTier: ActiveTierId, override: string | null): EmbeddingModelEntry {
  const chosen = override !== null ? EMBEDDING_MODELS.find((m) => m.id === override) : undefined;
  if (chosen) return chosen;
  const entry = EMBEDDING_MODELS.find((m) => m.tier.includes(detectedTier));
  if (!entry) throw new Error(`no embedding model for tier ${detectedTier}`);
  return entry;
}
