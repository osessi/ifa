import type { MemoryItemKind } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { getSetting, setSetting } from '../settings/store.js';

const MODEL_KEY = 'memory.vec_model';
/** Bumped when the table or its triggers change: `ensure` then rebuilds. */
const SCHEMA = 2;
/** sqlite-vec's largest k. */
const MAX_K = 4096;

export interface VecModel {
  id: string;
  dim: number;
}

export interface KnnFilter {
  kinds?: MemoryItemKind[];
  excludeLocalOnly?: boolean;
  excludeTainted?: boolean;
  /** Document time (epoch ms), `from` included, `to` excluded. */
  from?: number;
  to?: number;
}

/** sqlite-vec takes vectors as raw little-endian float32 bytes. */
const blob = (v: Float32Array): Buffer => Buffer.from(v.buffer, v.byteOffset, v.byteLength);

/**
 * sqlite-vec `vec0` table over `memory_docs` (one vector per document, cosine distance). Its dimension
 * follows the embedding model, so it is created at runtime, never by a migration. It mirrors the
 * document's kind, flags and time (filtered before the k nearest are taken); triggers on `memory_docs`
 * keep them in sync and drop the vector when the document is deleted or its text changes.
 * Deleted vectors are zeroed in the shadow tables (checked by a test), on top of `secure_delete`.
 */
export class VectorIndex {
  constructor(private readonly db: Db) {}

  /** Model of the current table; `null` when there is none or it predates this schema. */
  model(): VecModel | null {
    const s = getSetting(this.db, MODEL_KEY) as { id?: unknown; dim?: unknown; schema?: unknown } | null;
    const exists = this.db.raw.prepare("SELECT 1 FROM sqlite_master WHERE name = 'memory_vec'").get() !== undefined;
    return exists && s?.schema === SCHEMA && typeof s.id === 'string' && typeof s.dim === 'number' ? { id: s.id, dim: s.dim } : null;
  }

  /** Creates the table for `model`; any other table (other model or schema) is dropped and every document re-queued. */
  ensure(model: VecModel): 'ready' | 'rebuilt' {
    if (!Number.isInteger(model.dim) || model.dim < 1 || model.dim > 8192) throw new Error(`bad embedding dimension ${model.dim}`);
    const current = this.model();
    if (current?.id === model.id && current.dim === model.dim) return 'ready';
    const fresh =
      getSetting(this.db, MODEL_KEY) === null &&
      this.db.raw.prepare("SELECT 1 FROM sqlite_master WHERE name = 'memory_vec'").get() === undefined;
    this.db.raw.transaction(() => {
      this.db.raw.exec(`
        DROP TABLE IF EXISTS memory_vec;
        CREATE VIRTUAL TABLE memory_vec USING vec0(doc_id integer primary key, kind text, local_only boolean,
          tainted boolean, ts integer, embedding float[${model.dim}] distance_metric=cosine);
        DROP TRIGGER IF EXISTS memory_vec_doc_flags;
        CREATE TRIGGER memory_vec_doc_flags AFTER UPDATE OF local_only, tainted, ts ON memory_docs BEGIN
          UPDATE memory_vec SET local_only = new.local_only, tainted = new.tainted, ts = new.ts WHERE doc_id = new.id;
        END;
        DROP TRIGGER IF EXISTS memory_vec_doc_text;
        CREATE TRIGGER memory_vec_doc_text AFTER UPDATE OF text ON memory_docs WHEN old.text IS NOT new.text BEGIN
          DELETE FROM memory_vec WHERE doc_id = old.id;
        END;
        DROP TRIGGER IF EXISTS memory_vec_doc_delete;
        CREATE TRIGGER memory_vec_doc_delete AFTER DELETE ON memory_docs BEGIN
          DELETE FROM memory_vec WHERE doc_id = old.id;
        END;`);
      if (!fresh) this.db.raw.exec("UPDATE memory_docs SET embed_state = 'pending'");
      setSetting(this.db, MODEL_KEY, { id: model.id, dim: model.dim, schema: SCHEMA });
    })();
    return fresh ? 'ready' : 'rebuilt';
  }

  /** Stores the vector of a document, with the document's own kind, flags and time; no-op if it is gone. */
  upsert(docId: number, v: Float32Array): void {
    this.db.raw.transaction(() => {
      // vec0 has no upsert, and wants a BigInt for its integer key.
      this.db.raw.prepare('DELETE FROM memory_vec WHERE doc_id = ?').run(BigInt(docId));
      this.db.raw
        .prepare(
          `INSERT INTO memory_vec (doc_id, kind, local_only, tainted, ts, embedding)
           SELECT id, kind, local_only, tainted, ts, ? FROM memory_docs WHERE id = ?`,
        )
        .run(blob(v), BigInt(docId));
    })();
  }

  /** Returns how many vectors were deleted. */
  delete(docIds: number[]): number {
    const del = this.db.raw.prepare('DELETE FROM memory_vec WHERE doc_id = ?');
    return this.db.raw.transaction(() => docIds.reduce((n, id) => n + del.run(BigInt(id)).changes, 0))();
  }

  /** The `k` (1..4096) nearest documents that pass `filter`, closest first; an empty `kinds` list matches nothing. */
  knn(v: Float32Array, k: number, filter: KnnFilter = {}): { docId: number; distance: number }[] {
    const { kinds } = filter;
    if (kinds?.length === 0) return [];
    const where: string[] = [];
    const args: unknown[] = [blob(v), Math.min(MAX_K, Math.max(1, Math.floor(k) || 1))];
    if (kinds) {
      where.push(`kind IN (${kinds.map(() => '?').join(', ')})`);
      args.push(...kinds);
    }
    if (filter.excludeLocalOnly) where.push('local_only = 0');
    if (filter.excludeTainted) where.push('tainted = 0');
    if (filter.from !== undefined) {
      where.push('ts >= ?');
      args.push(BigInt(Math.ceil(filter.from)));
    }
    if (filter.to !== undefined) {
      where.push('ts < ?');
      args.push(BigInt(Math.ceil(filter.to)));
    }
    const sql = `SELECT doc_id, distance FROM memory_vec WHERE embedding MATCH ? AND k = ?${where.map((w) => ` AND ${w}`).join('')} ORDER BY distance`;
    return (this.db.raw.prepare(sql).all(...args) as { doc_id: number; distance: number }[]).map((r) => ({
      docId: r.doc_id,
      distance: r.distance,
    }));
  }

  count(): number {
    return (this.db.raw.prepare('SELECT count(*) AS n FROM memory_vec').get() as { n: number }).n;
  }
}
