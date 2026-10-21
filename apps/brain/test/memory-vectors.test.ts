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
      index.upsert(ids[ref]!, kind, await vec(embedder, text));
    }
    const q = await vec(embedder, 'meeting with Jean in Cotonou today');
    expect(index.knn(q, 3)[0]!.docId).toBe(ids.e1);
    const facts = index.knn(q, 3, ['fact']);
    expect(facts.map((r) => r.docId)).toEqual([ids.f1, ids.f2]);
    expect(facts[0]!.distance).toBeLessThan(facts[1]!.distance);
    expect(index.knn(q, 3, ['fact', 'episode'])).toHaveLength(3);
    expect(index.knn(q, 3, [])).toEqual([]);
  });

  it('upsert_replaces_the_vector', async () => {
    const { store, index, embedder } = setup();
    const id = store.indexDoc('fact', 'f1', 'x', NOW, FLAGS);
    index.upsert(id, 'fact', await vec(embedder, 'blue car'));
    index.upsert(id, 'fact', await vec(embedder, 'red house'));
    expect(index.count()).toBe(1);
    expect(index.knn(await vec(embedder, 'red house'), 1)[0]!.distance).toBeLessThan(1e-5);
  });

  it('delete_zeroes_vector_bytes', () => {
    const { db, store, index } = setup();
    const id = store.indexDoc('fact', 'f1', 'x', NOW, FLAGS);
    const v = new Float32Array(64).map((_, i) => 0.123456 + i * 0.000731);
    const needle = Buffer.from(v.buffer, 0, 16);
    index.upsert(id, 'fact', v);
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
    index.upsert(1, 'episode', new Float32Array(32).fill(1));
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
    const seen: number[] = [];
    const recording: Embedder = {
      modelId: embedder.modelId,
      dim: embedder.dim,
      state: () => 'ready',
      unload: async () => {},
      embed: (texts, purpose, signal) => {
        seen.push(...texts.map((t) => t.length));
        return embedder.embed(texts, purpose, signal);
      },
    };
    // The tail word is only in the last chunk, yet it still pulls the document closer.
    const id = store.indexDoc('summary', 's1', `${'alpha '.repeat(500)}zorglub`, NOW, FLAGS);
    await indexPending({ db, store, index, embedder: recording }, {});
    expect(seen.length).toBeGreaterThan(1);
    expect(Math.max(...seen)).toBeLessThanOrEqual(1500);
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
});
