import type { MemoryItemKind } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { getSetting, setSetting } from '../settings/store.js';

const MODEL_KEY = 'memory.vec_model';

/** sqlite-vec takes vectors as raw little-endian float32 bytes. */
const blob = (v: Float32Array): Buffer => Buffer.from(v.buffer, v.byteOffset, v.byteLength);

/**
 * sqlite-vec `vec0` table over `memory_docs` (one vector per document, cosine distance). Its dimension
 * follows the embedding model, so it is created at runtime, never by a migration. Deleted vectors are
 * zeroed in the shadow tables (checked by a test), on top of `secure_delete`.
 */
export class VectorIndex {
  constructor(private readonly db: Db) {}

  /** Creates the table for `model`; another model than the stored one drops every vector and re-queues every document. */
  ensure(model: { id: string; dim: number }): 'ready' | 'rebuilt' {
    if (!Number.isInteger(model.dim) || model.dim < 1 || model.dim > 8192) throw new Error(`bad embedding dimension ${model.dim}`);
    const stored = getSetting(this.db, MODEL_KEY) as { id?: unknown; dim?: unknown } | null;
    const exists = this.db.raw.prepare("SELECT 1 FROM sqlite_master WHERE name = 'memory_vec'").get() !== undefined;
    if (exists && stored?.id === model.id && stored.dim === model.dim) return 'ready';
    const fresh = !exists && stored === null;
    this.db.raw.transaction(() => {
      this.db.raw.exec('DROP TABLE IF EXISTS memory_vec');
      this.db.raw.exec(
        `CREATE VIRTUAL TABLE memory_vec USING vec0(doc_id integer primary key, kind text, embedding float[${model.dim}] distance_metric=cosine)`,
      );
      if (!fresh) this.db.raw.exec("UPDATE memory_docs SET embed_state = 'pending'");
      setSetting(this.db, MODEL_KEY, { id: model.id, dim: model.dim });
    })();
    return fresh ? 'ready' : 'rebuilt';
  }

  upsert(docId: number, kind: MemoryItemKind, v: Float32Array): void {
    // vec0 has no upsert, and wants a BigInt for its integer key.
    this.db.raw.transaction(() => {
      this.db.raw.prepare('DELETE FROM memory_vec WHERE doc_id = ?').run(BigInt(docId));
      this.db.raw.prepare('INSERT INTO memory_vec (doc_id, kind, embedding) VALUES (?, ?, ?)').run(BigInt(docId), kind, blob(v));
    })();
  }

  /** Returns how many vectors were deleted. */
  delete(docIds: number[]): number {
    const del = this.db.raw.prepare('DELETE FROM memory_vec WHERE doc_id = ?');
    return this.db.raw.transaction(() => docIds.reduce((n, id) => n + del.run(BigInt(id)).changes, 0))();
  }

  /** The `k` nearest documents, closest first; `kinds` filters on the item kind (an empty list matches nothing). */
  knn(v: Float32Array, k: number, kinds?: MemoryItemKind[]): { docId: number; distance: number }[] {
    if (kinds?.length === 0) return [];
    const filter = kinds ? ` AND kind IN (${kinds.map(() => '?').join(', ')})` : '';
    return (
      this.db.raw
        .prepare(`SELECT doc_id, distance FROM memory_vec WHERE embedding MATCH ? AND k = ?${filter} ORDER BY distance`)
        .all(blob(v), k, ...(kinds ?? [])) as { doc_id: number; distance: number }[]
    ).map((r) => ({ docId: r.doc_id, distance: r.distance }));
  }

  count(): number {
    return (this.db.raw.prepare('SELECT count(*) AS n FROM memory_vec').get() as { n: number }).n;
  }
}
