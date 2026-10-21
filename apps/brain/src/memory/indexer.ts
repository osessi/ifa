import type { Db } from '../db/open.js';
import { l2normalize, type Embedder } from './embedding/embedder.js';
import type { MemoryStore } from './store.js';
import type { VectorIndex } from './vectors.js';

/** ≈ 400 tokens of French: under the 512-token context of the embedding models. */
export const CHUNK_CHARS = 1_500;
/** shortcut: text past 8 chunks (12 000 chars) is not embedded (still found by FTS); raise if long summaries miss. */
const MAX_CHUNKS = 8;

interface PendingDoc {
  id: number;
  text: string;
  ts: number;
}

/** Pending documents after (ts, id), oldest first; those of items being forgotten are left alone. */
const PENDING = `
  FROM memory_docs d
  WHERE d.embed_state = 'pending'
    AND NOT (d.kind = 'episode' AND EXISTS (SELECT 1 FROM episodes x WHERE x.id = d.ref_id AND x.forget_at IS NOT NULL))
    AND NOT (d.kind = 'fact' AND EXISTS (SELECT 1 FROM facts x WHERE x.id = d.ref_id AND x.forget_at IS NOT NULL))
    AND NOT (d.kind = 'entity' AND EXISTS (SELECT 1 FROM entities x WHERE x.id = d.ref_id AND x.forget_at IS NOT NULL))`;

/** Consecutive pieces of at most CHUNK_CHARS, cut after a space when there is one in the second half. */
function chunks(text: string): string[] {
  const out: string[] = [];
  for (let at = 0; at < text.length && out.length < MAX_CHUNKS; ) {
    let end = Math.min(at + CHUNK_CHARS, text.length);
    if (end < text.length) {
      const space = text.slice(at + CHUNK_CHARS / 2, end).search(/\s\S*$/);
      if (space >= 0) end = at + CHUNK_CHARS / 2 + space + 1;
      else if (/[\uD800-\uDBFF]/.test(text[end - 1]!)) end--;
    }
    out.push(text.slice(at, end));
    at = end;
  }
  return out;
}

/** Normalised mean of the chunk vectors, weighted by chunk length; `null` when every chunk was blank. */
function mean(pieces: string[], vectors: (Float32Array | null)[], dim: number): Float32Array | null {
  const sum = new Float32Array(dim);
  let any = false;
  vectors.forEach((v, i) => {
    if (!v) return;
    any = true;
    v.forEach((x, j) => (sum[j]! += x * pieces[i]!.length));
  });
  return any ? l2normalize(sum) : null;
}

/**
 * Embeds pending documents in one pass, oldest first, `batch` documents at a time; stops between
 * batches when `signal` aborts or once `limit` documents were looked at. A blank document is marked done with no vector (FTS still finds it).
 * A document changed, deleted or forgotten while it was being embedded is left as it is now; a
 * model change during the pass stops it with nothing written.
 */
export async function indexPending(
  deps: { db: Db; store: MemoryStore; index: VectorIndex; embedder: Embedder },
  opts: { batch?: number; signal?: AbortSignal; limit?: number },
): Promise<{ embedded: number; remaining: number }> {
  const { db, index, embedder } = deps;
  const batch = opts.batch ?? 32;
  index.ensure({ id: embedder.modelId, dim: embedder.dim });
  const next = db.raw.prepare(`SELECT d.id, d.text, d.ts ${PENDING} AND (d.ts, d.id) > (?, ?) ORDER BY d.ts, d.id LIMIT ?`);
  // Still pending, same text, item not being forgotten (checked again at write time).
  const current = db.raw.prepare(`SELECT d.text ${PENDING} AND d.id = ?`);
  const done = db.raw.prepare("UPDATE memory_docs SET embed_state = 'done' WHERE id = ?");
  let embedded = 0;
  let after = { ts: -Infinity, id: 0 };
  let seen = 0;
  const limit = opts.limit ?? Infinity;
  while (!opts.signal?.aborted && seen < limit) {
    const docs = next.all(after.ts, after.id, Math.min(batch, limit - seen)) as PendingDoc[];
    seen += docs.length;
    if (docs.length === 0) break;
    after = docs[docs.length - 1]!;
    const pieces = docs.map((d) => chunks(d.text));
    let vectors: (Float32Array | null)[];
    try {
      vectors = await embedder.embed(pieces.flat(), 'document', opts.signal);
    } catch (e) {
      if (opts.signal?.aborted) break;
      throw e;
    }
    const written = db.raw.transaction(() => {
      // The model may have changed while this batch was embedded: its vectors would not be comparable.
      const model = index.model();
      if (model?.id !== embedder.modelId || model.dim !== embedder.dim) return false;
      let at = 0;
      docs.forEach((d, i) => {
        const v = mean(pieces[i]!, vectors.slice(at, (at += pieces[i]!.length)), embedder.dim);
        const now = current.get(d.id) as { text: string } | undefined;
        if (now?.text !== d.text) return;
        if (v) {
          index.upsert(d.id, v);
          embedded++;
        } else index.delete([d.id]);
        done.run(d.id);
      });
      return true;
    })();
    if (!written) break;
  }
  const remaining = (db.raw.prepare(`SELECT count(*) AS n ${PENDING}`).get() as { n: number }).n;
  return { embedded, remaining };
}
