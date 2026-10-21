import type { Embedder } from '../../src/memory/embedding/embedder.js';
import { l2normalize } from '../../src/memory/embedding/embedder.js';
import { normName } from '../../src/memory/normalize.js';

/** FNV-1a, 32 bits. */
function fnv1a(s: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 0x01000193) >>> 0;
  return h;
}

/** Deterministic embedder for tests: each normalised word adds 1 to one dimension; texts sharing words are close. */
export class HashEmbedder implements Embedder {
  readonly modelId = 'hash-embedder';
  constructor(readonly dim = 64) {}

  state(): 'ready' {
    return 'ready';
  }

  async embed(texts: string[], _purpose: 'query' | 'document', signal?: AbortSignal): Promise<(Float32Array | null)[]> {
    signal?.throwIfAborted();
    return texts.map((text) => {
      if (!text.trim()) return null;
      const v = new Float32Array(this.dim);
      for (const token of normName(text).split(' ').filter(Boolean)) v[fnv1a(token) % this.dim]! += 1;
      return l2normalize(v);
    });
  }

  async unload(): Promise<void> {}
}
