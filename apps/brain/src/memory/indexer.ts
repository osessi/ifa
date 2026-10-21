import type { MemoryItemKind } from '@ifa/protocol';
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
  kind: MemoryItemKind;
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

/** Consecutive pieces of at most CHUNK_CHARS, never splitting a surrogate pair. */
function chunks(text: string): string[] {
  const out: string[] = [];
  for (let at = 0; at < text.length && out.length < MAX_CHUNKS; ) {
    let end = Math.min(at + CHUNK_CHARS, text.length);
    if (end < text.length && /[\uD800-\uDBFF]/.test(text[end - 1]!)) end--;
    out.push(text.slice(at, end));
    at = end;
  }
  return out;
}

/** Normalised mean of the chunk vectors; `null` when every chunk was blank. */
function mean(vectors: (Float32Array | null)[], dim: number): Float32Array | null {
  const present = vectors.filter((v): v is Float32Array => v !== null);
  if (present.length === 0) return null;
  const sum = new Float32Array(dim);
  for (const v of present) v.forEach((x, i) => (sum[i]! += x));
  return l2normalize(sum);
}

/**
 * Embeds pending documents in one pass, oldest first, `batch` documents at a time; stops between
 * batches when `signal` aborts. A blank document is marked done with no vector (FTS still finds it).
 * A document changed or deleted while it was being embedded is left as it is now.
 */
export async function indexPending(
  deps: { db: Db; store: MemoryStore; index: VectorIndex; embedder: Embedder },
  opts: { batch?: number; signal?: AbortSignal },
): Promise<{ embedded: number; remaining: number }> {
  const { db, index, embedder } = deps;
  const batch = opts.batch ?? 32;
  index.ensure({ id: embedder.modelId, dim: embedder.dim });
  const next = db.raw.prepare(`SELECT d.id, d.kind, d.text, d.ts ${PENDING} AND (d.ts, d.id) > (?, ?) ORDER BY d.ts, d.id LIMIT ?`);
  const current = db.raw.prepare("SELECT text FROM memory_docs WHERE id = ? AND embed_state = 'pending'");
  const done = db.raw.prepare("UPDATE memory_docs SET embed_state = 'done' WHERE id = ?");
  let embedded = 0;
  let after = { ts: -Infinity, id: 0 };
  while (!opts.signal?.aborted) {
    const docs = next.all(after.ts, after.id, batch) as PendingDoc[];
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
    db.raw.transaction(() => {
      let at = 0;
      docs.forEach((d, i) => {
        const v = mean(vectors.slice(at, (at += pieces[i]!.length)), embedder.dim);
        const now = current.get(d.id) as { text: string } | undefined;
        if (now?.text !== d.text) return;
        if (v) {
          index.upsert(d.id, d.kind, v);
          embedded++;
        } else index.delete([d.id]);
        done.run(d.id);
      });
    })();
  }
  const remaining = (db.raw.prepare(`SELECT count(*) AS n ${PENDING}`).get() as { n: number }).n;
  return { embedded, remaining };
}
