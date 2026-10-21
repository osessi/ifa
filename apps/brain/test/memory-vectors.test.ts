import { join } from 'node:path';
import type { MemoryItemKind } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import type { Embedder } from '../src/memory/embedding/embedder.js';
import { indexPending } from '../src/memory/indexer.js';
import { MemoryStore } from '../src/memory/store.js';
import { VectorIndex } from '../src/memory/vectors.js';
import { HashEmbedder } from './fakes/hashEmbedder.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const NOW = Date.UTC(2026, 9, 21);
const FLAGS = { localOnly: false, tainted: false };

function setup(): { db: Db; store: MemoryStore; index: VectorIndex; embedder: HashEmbedder } {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  const embedder = new HashEmbedder(64);
  const index = new VectorIndex(db);
  index.ensure({ id: embedder.modelId, dim: embedder.dim });
  return { db, store: new MemoryStore(db, () => NOW), index, embedder };
}

async function vec(embedder: Embedder, text: string): Promise<Float32Array> {
  return (await embedder.embed([text], 'document'))[0]!;
}

function states(db: Db): string[] {
  return (db.raw.prepare('SELECT embed_state FROM memory_docs').all() as { embed_state: string }[]).map((r) => r.embed_state);
}

function episode(store: MemoryStore, i: number): string {
  return store.createEpisode({
    ts: NOW + i,
    endedAt: NOW + i + 1,
    source: 'conversation',
    title: `Talk ${i}`,
    content: `Content number ${i}`,
    importance: 0.5,
    localOnly: false,
    tainted: false,
    extraction: 'pending',
  });
}

describe('vector index', () => {
  it('knn_finds_nearest_with_kind_filter', async () => {
    const { store, index, embedder } = setup();
    const docs: [MemoryItemKind, string, string][] = [
      ['fact', 'f1', 'Jean lives in Cotonou'],
      ['fact', 'f2', 'the car is blue'],
      ['episode', 'e1', 'meeting with Jean in Cotonou today'],
    ];
    const ids: Record<string, number> = {};
    for (const [kind, ref, text] of docs) {
      ids[ref] = store.indexDoc(kind, ref, text, NOW, FLAGS);
      index.upsert(ids[ref]!, await vec(embedder, text));
    }
    const q = await vec(embedder, 'meeting with Jean in Cotonou today');
    expect(index.knn(q, 3)[0]!.docId).toBe(ids.e1);
    const facts = index.knn(q, 3, { kinds: ['fact'] });
    expect(facts.map((r) => r.docId)).toEqual([ids.f1, ids.f2]);
    expect(facts[0]!.distance).toBeLessThan(facts[1]!.distance);
    expect(index.knn(q, 3, { kinds: ['fact', 'episode'] })).toHaveLength(3);
    expect(index.knn(q, 3, { kinds: [] })).toEqual([]);
  });

  it('upsert_replaces_the_vector', async () => {
    const { store, index, embedder } = setup();
    const id = store.indexDoc('fact', 'f1', 'x', NOW, FLAGS);
    index.upsert(id, await vec(embedder, 'blue car'));
    index.upsert(id, await vec(embedder, 'red house'));
    expect(index.count()).toBe(1);
    expect(index.knn(await vec(embedder, 'red house'), 1)[0]!.distance).toBeLessThan(1e-5);
  });

  it('delete_zeroes_vector_bytes', () => {
    const { db, store, index } = setup();
    const id = store.indexDoc('fact', 'f1', 'x', NOW, FLAGS);
    const v = new Float32Array(64).map((_, i) => 0.123456 + i * 0.000731);
    const needle = Buffer.from(v.buffer, 0, 16);
    index.upsert(id, v);
    const shadows = (db.raw.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'memory\\_vec\\_%' ESCAPE '\\'").all() as { name: string }[]).map((r) => r.name);
    const found = (): boolean =>
      shadows.some((t) =>
        (db.raw.prepare(`SELECT * FROM "${t}"`).raw().all() as unknown[][]).some((row) =>
          row.some((c) => Buffer.isBuffer(c) && c.includes(needle)),
        ),
      );
    expect(found()).toBe(true);
    expect(index.delete([id, 999])).toBe(1);
    expect(index.count()).toBe(0);
    expect(found()).toBe(false);
  });

  it('model_change_rebuilds', async () => {
    const { db, store, index, embedder } = setup();
    for (let i = 0; i < 3; i++) episode(store, i);
    await indexPending({ db, store, index, embedder }, {});
    expect(index.count()).toBe(3);
    expect(index.ensure({ id: 'hash-embedder', dim: 64 })).toBe('ready');
    expect(index.ensure({ id: 'b', dim: 32 })).toBe('rebuilt');
    expect(index.count()).toBe(0);
    expect(states(db)).toEqual(['pending', 'pending', 'pending']);
    // The new table takes vectors of the new dimension.
    index.upsert(1, new Float32Array(32).fill(1));
    expect(index.count()).toBe(1);
    expect(index.ensure({ id: 'b', dim: 32 })).toBe('ready');
    // Same model, reopened database: kept.
    expect(new VectorIndex(db).ensure({ id: 'b', dim: 32 })).toBe('ready');
  });

  it('index_pending_batches_and_aborts', async () => {
    const { db, store, index, embedder } = setup();
    for (let i = 0; i < 70; i++) episode(store, i);
    const ac = new AbortController();
    const aborting: Embedder = {
      modelId: embedder.modelId,
      dim: embedder.dim,
      state: () => 'ready',
      unload: async () => {},
      embed: async (texts, purpose, signal) => {
        const out = await embedder.embed(texts, purpose, signal);
        ac.abort();
        return out;
      },
    };
    expect(await indexPending({ db, store, index, embedder: aborting }, { batch: 32, signal: ac.signal })).toEqual({
      embedded: 32,
      remaining: 38,
    });
    // Oldest first.
    const done = db.raw.prepare("SELECT max(ts) AS m FROM memory_docs WHERE embed_state = 'done'").get() as { m: number };
    expect(done.m).toBe(NOW + 31);
    expect(await indexPending({ db, store, index, embedder }, { batch: 32 })).toEqual({ embedded: 38, remaining: 0 });
    expect(index.count()).toBe(70);
  });

  it('forgotten_docs_not_embedded', async () => {
    const { db, store, index, embedder } = setup();
    const kept = episode(store, 0);
    const forgotten = episode(store, 1);
    db.raw.prepare('UPDATE episodes SET forget_at = ? WHERE id = ?').run(NOW, forgotten);
    expect(await indexPending({ db, store, index, embedder }, {})).toEqual({ embedded: 1, remaining: 0 });
    const rows = db.raw.prepare('SELECT ref_id, embed_state FROM memory_docs ORDER BY ts').all();
    expect(rows).toEqual([
      { ref_id: kept, embed_state: 'done' },
      { ref_id: forgotten, embed_state: 'pending' },
    ]);
    expect(index.count()).toBe(1);
  });

  it('blank_texts_are_done_without_a_vector', async () => {
    const { db, store, index, embedder } = setup();
    store.indexDoc('fact', 'f1', '   ', NOW, FLAGS);
    expect(await indexPending({ db, store, index, embedder }, {})).toEqual({ embedded: 0, remaining: 0 });
    expect(states(db)).toEqual(['done']);
    expect(index.count()).toBe(0);
  });

  it('long_texts_are_embedded_in_chunks', async () => {
    const { db, store, index, embedder } = setup();
    const seen: string[] = [];
    const recording: Embedder = {
      modelId: embedder.modelId,
      dim: embedder.dim,
      state: () => 'ready',
      unload: async () => {},
      embed: (texts, purpose, signal) => {
        seen.push(...texts);
        return embedder.embed(texts, purpose, signal);
      },
    };
    // The tail word is only in the last chunk, yet it still pulls the document closer.
    const id = store.indexDoc('summary', 's1', `${'alphabet '.repeat(400)}zorglub`, NOW, FLAGS);
    await indexPending({ db, store, index, embedder: recording }, {});
    expect(seen.length).toBeGreaterThan(1);
    expect(Math.max(...seen.map((t) => t.length))).toBeLessThanOrEqual(1500);
    // Cut between words, and nothing lost.
    for (const t of seen.slice(0, -1)) expect(t.endsWith(' ')).toBe(true);
    expect(seen.join('')).toBe(`${'alphabet '.repeat(400)}zorglub`);
    const near = index.knn(await vec(embedder, 'zorglub'), 1)[0]!;
    expect(near.docId).toBe(id);
    expect(near.distance).toBeLessThan(1);
  });

  it('text_changed_while_embedding_stays_pending', async () => {
    const { db, store, index, embedder } = setup();
    store.indexDoc('fact', 'f1', 'old text', NOW, FLAGS);
    const racing: Embedder = {
      modelId: embedder.modelId,
      dim: embedder.dim,
      state: () => 'ready',
      unload: async () => {},
      embed: async (texts, purpose, signal) => {
        const out = await embedder.embed(texts, purpose, signal);
        store.indexDoc('fact', 'f1', 'new text', NOW, FLAGS);
        return out;
      },
    };
    expect(await indexPending({ db, store, index, embedder: racing }, {})).toEqual({ embedded: 0, remaining: 1 });
    expect(index.count()).toBe(0);
    expect(states(db)).toEqual(['pending']);
  });

  it('knn_filters_flags_and_time_and_clamps_k', async () => {
    const { store, index, embedder } = setup();
    const q = await vec(embedder, 'jean cotonou');
    const plain = store.indexDoc('fact', 'a', 'jean cotonou', NOW, FLAGS);
    const local = store.indexDoc('fact', 'b', 'jean cotonou', NOW + 10, { localOnly: true, tainted: false });
    const tainted = store.indexDoc('fact', 'c', 'jean cotonou', NOW + 20, { localOnly: false, tainted: true });
    for (const id of [plain, local, tainted]) index.upsert(id, q);
    const ids = (f: Parameters<VectorIndex['knn']>[2]) => index.knn(q, 10, f).map((r) => r.docId).sort();
    expect(ids({ excludeLocalOnly: true })).toEqual([plain, tainted]);
    expect(ids({ excludeTainted: true })).toEqual([plain, local]);
    expect(ids({ from: NOW + 10, to: NOW + 20 })).toEqual([local]);
    expect(index.knn(q, 0)).toHaveLength(1);
    expect(index.knn(q, 100_000)).toHaveLength(3);
  });

  it('doc_changes_follow_into_the_index', async () => {
    const { db, store, index, embedder } = setup();
    const q = await vec(embedder, 'jean');
    const a = store.indexDoc('fact', 'a', 'jean', NOW, FLAGS);
    const b = store.indexDoc('fact', 'b', 'jean', NOW, FLAGS);
    index.upsert(a, q);
    index.upsert(b, q);
    // Flags and time mirror the document.
    db.raw.prepare('UPDATE memory_docs SET local_only = 1, tainted = 1, ts = ? WHERE id = ?').run(NOW + 5, a);
    expect(index.knn(q, 10, { excludeLocalOnly: true }).map((r) => r.docId)).toEqual([b]);
    expect(index.knn(q, 10, { excludeTainted: true }).map((r) => r.docId)).toEqual([b]);
    expect(index.knn(q, 10, { from: NOW + 5 }).map((r) => r.docId)).toEqual([a]);
    // Same text: vector kept; new text: vector dropped (it describes the old text).
    store.indexDoc('fact', 'b', 'jean', NOW, FLAGS);
    expect(index.count()).toBe(2);
    store.indexDoc('fact', 'b', 'paul', NOW, FLAGS);
    expect(index.knn(q, 10).map((r) => r.docId)).toEqual([a]);
    // Deleting the document deletes its vector.
    store.removeDocs([{ kind: 'fact', refId: 'a' }]);
    expect(index.count()).toBe(0);
  });

  it('model_reports_the_current_table', () => {
    const { db, index } = setup();
    expect(index.model()).toEqual({ id: 'hash-embedder', dim: 64 });
    // A table of an older schema version is rebuilt.
    db.raw.prepare("UPDATE settings SET value_json = ? WHERE key = 'memory.vec_model'").run(JSON.stringify({ id: 'hash-embedder', dim: 64 }));
    expect(index.model()).toBeNull();
    expect(index.ensure({ id: 'hash-embedder', dim: 64 })).toBe('rebuilt');
  });

  it('setting_without_table_rebuilds', () => {
    const { db, index } = setup();
    db.raw.exec('DROP TABLE memory_vec');
    expect(index.model()).toBeNull();
    expect(index.ensure({ id: 'hash-embedder', dim: 64 })).toBe('rebuilt');
    expect(index.count()).toBe(0);
  });

  it('first_ensure_is_ready', () => {
    const db = openDatabase(join(tmp(), 'other.db'), KEY_A);
    expect(new VectorIndex(db).model()).toBeNull();
    expect(new VectorIndex(db).ensure({ id: 'x', dim: 8 })).toBe('ready');
  });

  /** Embedder that runs `during` once, after embedding and before the indexer writes. */
  function during(embedder: HashEmbedder, fn: () => void): Embedder {
    let once = false;
    return {
      modelId: embedder.modelId,
      dim: embedder.dim,
      state: () => 'ready',
      unload: async () => {},
      embed: async (texts, purpose, signal) => {
        const out = await embedder.embed(texts, purpose, signal);
        if (!once) fn();
        once = true;
        return out;
      },
    };
  }

  it('model_change_during_embedding_writes_nothing', async () => {
    const { db, store, index, embedder } = setup();
    for (let i = 0; i < 3; i++) episode(store, i);
    // Another embedder of the same dimension took over the table meanwhile.
    const racing = during(embedder, () => index.ensure({ id: 'other', dim: 64 }));
    expect(await indexPending({ db, store, index, embedder: racing }, {})).toEqual({ embedded: 0, remaining: 3 });
    expect(index.count()).toBe(0);
    expect(index.model()).toEqual({ id: 'other', dim: 64 });
  });

  it('doc_deleted_or_forgotten_during_embedding_gets_no_vector', async () => {
    const { db, store, index, embedder } = setup();
    const gone = episode(store, 0);
    const forgotten = episode(store, 1);
    const kept = episode(store, 2);
    const racing = during(embedder, () => {
      store.removeDocs([{ kind: 'episode', refId: gone }]);
      db.raw.prepare('UPDATE episodes SET forget_at = ? WHERE id = ?').run(NOW, forgotten);
    });
    expect(await indexPending({ db, store, index, embedder: racing }, {})).toEqual({ embedded: 1, remaining: 0 });
    const vectors = db.raw.prepare('SELECT doc_id FROM memory_vec').all() as { doc_id: number }[];
    const keptDoc = db.raw.prepare("SELECT id FROM memory_docs WHERE ref_id = ?").get(kept) as { id: number };
    expect(vectors.map((r) => r.doc_id)).toEqual([keptDoc.id]);
  });
});
