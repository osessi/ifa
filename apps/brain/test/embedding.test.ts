import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, truncateSync, utimesSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HardwareInfo } from '@ifa/protocol';
import { log } from '../src/log.js';
import { LocalEmbedder } from '../src/memory/embedding/embedder.js';
import { EMBEDDING_MODELS, EMBEDDING_SUBDIR, selectEmbeddingModel, type EmbeddingModelEntry } from '../src/memory/embedding/models.js';
import { BackendCrashError, type LlamaBackend, type LoadEmbeddingOptions } from '../src/models/local/backend.js';
import { LocalModelStore } from '../src/models/local/download.js';
import { ACTIVE_TIERS, selectTier } from '../src/models/local/tiers.js';
import { workerBackend } from '../src/models/local/worker-client.js';
import { decodeVector, encodeVector } from '../src/models/local/worker-protocol.js';
import { ModelError } from '../src/models/types.js';
import { HashEmbedder } from './fakes/hashEmbedder.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();
const FAKE = fileURLToPath(new URL('./fixtures/fake-llm-worker.mjs', import.meta.url));

const hw: HardwareInfo = {
  os: 'macos',
  arch: 'x86_64',
  appleSilicon: false,
  ramGb: 16,
  physicalCores: 8,
  gpu: 'none',
  vramGb: null,
  onBattery: false,
  cpuBrand: 'Intel',
};

const granite = EMBEDDING_MODELS.find((m) => m.id === 'granite-embedding-278m-multilingual-q8')!;
const qwen3 = EMBEDDING_MODELS.find((m) => m.id === 'qwen3-embedding-0.6b-q8')!;

/** Models dir holding a stub file of the expected size for `entry` (sparse: no disk used). */
function modelsDirWith(entry: EmbeddingModelEntry): string {
  const dir = tmp();
  mkdirSync(join(dir, EMBEDDING_SUBDIR));
  writeFileSync(join(dir, EMBEDDING_SUBDIR, entry.file), 'gguf');
  truncateSync(join(dir, EMBEDDING_SUBDIR, entry.file), entry.sizeBytes);
  return dir;
}

/** Fake backend: records loads and texts, answers `vector(text)`. */
function fakeBackend(vector: (text: string) => number[]) {
  const seen = { loads: [] as LoadEmbeddingOptions[], texts: [] as string[], disposed: 0, crashNext: false, failLoad: false };
  const backend: LlamaBackend = {
    load: () => Promise.reject(new Error('unused')),
    async loadEmbedding(options) {
      seen.loads.push(options);
      if (seen.failLoad) throw new Error('llama.cpp: failed to load model');
      return {
        async embed(texts) {
          if (seen.crashNext) {
            seen.crashNext = false;
            throw new BackendCrashError('crash');
          }
          seen.texts.push(...texts);
          return texts.map((t) => Float32Array.from(vector(t)));
        },
        async dispose() {
          seen.disposed++;
        },
      };
    },
  };
  return { backend, seen };
}

const unit = (dim: number) => () => {
  const v = new Array<number>(dim).fill(0);
  v[0] = 1;
  return v;
};

afterEach(() => {
  vi.useRealTimers();
});

describe('embedding models', () => {
  it('embedding_table_complete', () => {
    expect(EMBEDDING_MODELS.map((m) => m.id).sort()).toEqual(['granite-embedding-278m-multilingual-q8', 'qwen3-embedding-0.6b-q8']);
    for (const m of EMBEDDING_MODELS) {
      expect(m.revision).toMatch(/^[0-9a-f]{40}$/);
      expect(m.sha256).toMatch(/^[0-9a-f]{64}$/);
      expect(['Apache-2.0', 'MIT']).toContain(m.license);
      expect(m.dim).toBeGreaterThan(0);
    }
    for (const tier of ACTIVE_TIERS) expect(EMBEDDING_MODELS.filter((m) => m.tier.includes(tier)), tier).toHaveLength(1);
  });

  it('select_by_detected_tier', () => {
    expect(selectEmbeddingModel('cpu-s', null).id).toBe(granite.id);
    expect(selectEmbeddingModel('metal-s', null).id).toBe(granite.id);
    expect(selectEmbeddingModel('metal-l', null).id).toBe(qwen3.id);
    expect(selectEmbeddingModel('cpu-s', 'qwen3-embedding-0.6b-q8').id).toBe(qwen3.id);
    expect(selectEmbeddingModel('cpu-s', 'nope').id).toBe(granite.id);
  });
});

describe('LocalEmbedder', () => {
  it('prefix_by_purpose', async () => {
    const { backend, seen } = fakeBackend(unit(qwen3.dim));
    const modelsDir = modelsDirWith(qwen3);
    const embedder = new LocalEmbedder({ modelsDir, entry: qwen3, hardware: hw, onBattery: () => false, backend });
    await embedder.embed(['Où habite Awa ?'], 'query');
    await embedder.embed(['Awa habite à Cotonou.'], 'document');
    expect(seen.texts).toEqual(['Instruct: Given a question, retrieve the personal memories that answer it\nQuery: Où habite Awa ?', 'Awa habite à Cotonou.']);
    // CPU machine on AC power: no Metal, min(4, 8 / 2) threads, context of the table.
    expect(seen.loads).toEqual([
      { modelPath: join(modelsDir, EMBEDDING_SUBDIR, qwen3.file), gpu: false, gpuLayers: 0, contextSize: 512, threads: 4 },
    ]);
    await embedder.unload();
  });

  it('two_threads_on_battery_and_metal_when_usable', async () => {
    const { backend, seen } = fakeBackend(unit(granite.dim));
    const m1: HardwareInfo = { ...hw, arch: 'aarch64', appleSilicon: true, gpu: 'metal' };
    const embedder = new LocalEmbedder({ modelsDir: modelsDirWith(granite), entry: granite, hardware: m1, onBattery: () => true, backend });
    await embedder.embed(['x'], 'document');
    expect(seen.loads[0]).toMatchObject({ gpu: 'metal', gpuLayers: 'auto', threads: 2 });
    await embedder.unload();
  });

  it('vectors_normalised_and_decoded', async () => {
    const entry = { ...granite, dim: 2 };
    const { backend } = fakeBackend(() => [3, 4]);
    const embedder = new LocalEmbedder({ modelsDir: modelsDirWith(entry), entry, hardware: hw, onBattery: () => false, backend });
    const [v] = await embedder.embed(['a'], 'document');
    expect(Array.from(v!)).toEqual([Math.fround(0.6), Math.fround(0.8)]);
    await embedder.unload();

    const vector = Float32Array.from({ length: 1024 }, (_, i) => Math.sin(i) * 1e3);
    expect(decodeVector(encodeVector(vector))).toEqual(vector);
    expect(decodeVector('AAA=')).toBeNull();
  });

  it('batches_of_32_and_long_texts_cut', async () => {
    const { backend, seen } = fakeBackend(unit(granite.dim));
    const embedder = new LocalEmbedder({ modelsDir: modelsDirWith(granite), entry: granite, hardware: hw, onBattery: () => false, backend });
    const out = await embedder.embed([...Array.from({ length: 40 }, (_, i) => `t${i}`), 'x'.repeat(9_000)], 'document');
    expect(out).toHaveLength(41);
    expect(seen.texts.at(-1)).toHaveLength(4_000);
    await embedder.unload();
  });

  it('missing_file_is_absent', async () => {
    const { backend, seen } = fakeBackend(unit(granite.dim));
    const embedder = new LocalEmbedder({ modelsDir: tmp(), entry: granite, hardware: hw, onBattery: () => false, backend });
    expect(embedder.state()).toBe('absent');
    const error = await embedder.embed(['a'], 'query').catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ModelError);
    expect((error as ModelError).code).toBe('provider');
    expect(seen.loads).toEqual([]);
  });

  it('unloads_after_idle', async () => {
    vi.useFakeTimers();
    const { backend, seen } = fakeBackend(unit(granite.dim));
    const embedder = new LocalEmbedder({ modelsDir: modelsDirWith(granite), entry: granite, hardware: hw, onBattery: () => false, backend });
    expect(embedder.state()).toBe('idle');
    await embedder.embed(['a'], 'document');
    expect(embedder.state()).toBe('ready');
    await vi.advanceTimersByTimeAsync(119_000);
    await embedder.embed(['b'], 'document');
    await vi.advanceTimersByTimeAsync(119_000);
    expect(seen.disposed).toBe(0);
    await vi.advanceTimersByTimeAsync(1_000);
    expect(seen.disposed).toBe(1);
    expect(embedder.state()).toBe('idle');
    expect(seen.loads).toHaveLength(1);
  });

  it('idle_unload_failure_logs_only_the_error_name', async () => {
    vi.useFakeTimers();
    const warn = vi.spyOn(log, 'warn').mockImplementation(() => {});
    const { backend } = fakeBackend(unit(granite.dim));
    const load = backend.loadEmbedding!.bind(backend);
    backend.loadEmbedding = async (o) => ({
      ...(await load(o)),
      dispose: () => Promise.reject(new TypeError('/models/embeddings/secret-path.gguf')),
    });
    const embedder = new LocalEmbedder({ modelsDir: modelsDirWith(granite), entry: granite, hardware: hw, onBattery: () => false, backend });
    await embedder.embed(['a'], 'document');
    await vi.advanceTimersByTimeAsync(120_000);
    expect(warn).toHaveBeenCalledWith('embedding unload:', 'TypeError');
    warn.mockRestore();
  });

  it('crash_is_absent_then_restarts_once', async () => {
    const { backend, seen } = fakeBackend(unit(granite.dim));
    const embedder = new LocalEmbedder({ modelsDir: modelsDirWith(granite), entry: granite, hardware: hw, onBattery: () => false, backend });
    await embedder.embed(['a'], 'document');
    seen.crashNext = true;
    await expect(embedder.embed(['b'], 'document')).rejects.toBeInstanceOf(ModelError);
    expect(embedder.state()).toBe('absent');
    // Next call restarts the worker.
    await embedder.embed(['c'], 'document');
    expect(seen.loads).toHaveLength(2);
    seen.crashNext = true;
    await expect(embedder.embed(['d'], 'document')).rejects.toBeInstanceOf(ModelError);
    // Second crash: absent for the session, never reloaded.
    await expect(embedder.embed(['e'], 'document')).rejects.toBeInstanceOf(ModelError);
    expect(embedder.state()).toBe('absent');
    expect(seen.loads).toHaveLength(2);
  });

  it('empty_texts_never_reach_the_worker', async () => {
    const { backend, seen } = fakeBackend(unit(qwen3.dim));
    const embedder = new LocalEmbedder({ modelsDir: modelsDirWith(qwen3), entry: qwen3, hardware: hw, onBattery: () => false, backend });
    expect(await embedder.embed(['', ' \n\t'], 'query')).toEqual([null, null]);
    expect(seen.loads).toEqual([]);
    const out = await embedder.embed(['', 'Awa', '  '], 'document');
    expect(out.map((v) => v === null)).toEqual([true, false, true]);
    expect(seen.texts).toEqual(['Awa']);
    await embedder.unload();
  });

  it('bad_model_file_loads_once', async () => {
    const { backend, seen } = fakeBackend(unit(granite.dim));
    const modelsDir = modelsDirWith(granite);
    const embedder = new LocalEmbedder({ modelsDir, entry: granite, hardware: hw, onBattery: () => false, backend });
    seen.failLoad = true;
    for (let i = 0; i < 3; i++) await expect(embedder.embed(['a'], 'document')).rejects.toBeInstanceOf(ModelError);
    expect(seen.loads).toHaveLength(1);
    expect(embedder.state()).toBe('absent');
    // A new file (downloaded again): tried again.
    seen.failLoad = false;
    utimesSync(join(modelsDir, EMBEDDING_SUBDIR, granite.file), new Date(), new Date(Date.now() + 5_000));
    expect(embedder.state()).toBe('idle');
    await embedder.embed(['a'], 'document');
    expect(seen.loads).toHaveLength(2);
    await embedder.unload();
  });

  it('wrong_size_file_is_absent', async () => {
    const { backend, seen } = fakeBackend(unit(granite.dim));
    const modelsDir = tmp();
    mkdirSync(join(modelsDir, EMBEDDING_SUBDIR));
    writeFileSync(join(modelsDir, EMBEDDING_SUBDIR, granite.file), 'gguf');
    const embedder = new LocalEmbedder({ modelsDir, entry: granite, hardware: hw, onBattery: () => false, backend });
    expect(embedder.state()).toBe('absent');
    await expect(embedder.embed(['a'], 'document')).rejects.toBeInstanceOf(ModelError);
    expect(seen.loads).toEqual([]);
  });

  it('wrong_dimension_or_zero_vector_is_a_violation', async () => {
    let bad: number[] = [1, 0];
    const { backend, seen } = fakeBackend(() => bad);
    const embedder = new LocalEmbedder({ modelsDir: modelsDirWith(granite), entry: granite, hardware: hw, onBattery: () => false, backend });
    await expect(embedder.embed(['a'], 'document')).rejects.toBeInstanceOf(ModelError);
    expect(seen.disposed).toBe(1);
    expect(embedder.state()).toBe('absent');
    bad = new Array<number>(granite.dim).fill(0);
    await expect(embedder.embed(['a'], 'document')).rejects.toBeInstanceOf(ModelError);
    expect(seen.disposed).toBe(2);
    // Two violations: the crash budget is spent.
    await expect(embedder.embed(['a'], 'document')).rejects.toBeInstanceOf(ModelError);
    expect(seen.loads).toHaveLength(2);
  });

  it('cut_never_splits_a_surrogate_pair', async () => {
    const { backend, seen } = fakeBackend(unit(granite.dim));
    const embedder = new LocalEmbedder({ modelsDir: modelsDirWith(granite), entry: granite, hardware: hw, onBattery: () => false, backend });
    await embedder.embed(['a'.repeat(3_999) + '😀'], 'document');
    expect(seen.texts[0]).toBe('a'.repeat(3_999));
    await embedder.unload();
  });

  it('hash_embedder_puts_shared_words_close', async () => {
    const e = new HashEmbedder();
    const [a, b, c] = await e.embed(['Réunion avec Awa', 'rendez-vous avec awa', 'météo à Paris'], 'document');
    const dot = (x: Float32Array, y: Float32Array) => x.reduce((s, v, i) => s + v * y[i]!, 0);
    expect(dot(a!, b!)).toBeGreaterThan(dot(a!, c!));
    expect(dot(a!, a!)).toBeCloseTo(1);
  });
});

describe('embedding worker', () => {
  it('low_priority_spawn', async () => {
    const journal = join(tmp(), 'journal.ndjson');
    const calls: [number, number][] = [];
    const backend = workerBackend({ args: [FAKE, journal], lowPriority: true, setPriority: (pid, p) => void calls.push([pid, p]) });
    const loaded = await backend.loadEmbedding!({ modelPath: '/m.gguf', gpu: false, gpuLayers: 0, contextSize: 512, threads: 2 });
    const start = readFileSync(journal, 'utf8')
      .split('\n')
      .filter(Boolean)
      .map((l) => JSON.parse(l) as { event: string; pid?: number; env?: string[] })
      .find((e) => e.event === 'start')!;
    expect(calls).toEqual([[start.pid, 10]]);
    expect(start.env!.filter((k) => k !== '__CF_USER_TEXT_ENCODING')).toEqual([]);
    expect((await loaded.embed(['ab', 'abc'])).map((v) => Array.from(v))).toEqual([
      [2, 1],
      [3, 1],
    ]);
    // Output not matching the request kills the worker.
    await expect(loaded.embed(['bad-vectors'])).rejects.toBeInstanceOf(BackendCrashError);
    expect(loaded.alive!()).toBe(false);
    await loaded.dispose();
  });

  it('priority_failure_is_ignored', async () => {
    const journal = join(tmp(), 'journal.ndjson');
    const backend = workerBackend({
      args: [FAKE, journal],
      lowPriority: true,
      setPriority: () => {
        throw new Error('EPERM');
      },
    });
    const loaded = await backend.loadEmbedding!({ modelPath: '/m.gguf', gpu: false, gpuLayers: 0, contextSize: 512, threads: 2 });
    expect(await loaded.embed(['a'])).toHaveLength(1);
    await loaded.dispose();
  });
});

describe('library', () => {
  it('library_lists_embedding_models', () => {
    const dir = tmp();
    const store = new LocalModelStore(dir, { fetch: (() => Promise.reject(new Error('no network'))) as typeof fetch });
    const library = store.library(hw, { profile: 'auto', override: null });
    const embedding = library.filter((m) => m.group === 'embedding');
    expect(embedding.map((m) => m.id).sort()).toEqual([granite.id, qwen3.id]);
    // CPU machine: Granite is the recommended one.
    expect(embedding.find((m) => m.recommended)?.id).toBe(selectEmbeddingModel(selectTier(hw, { profile: 'auto', override: null }).detectedTier, null).id);
    expect(embedding.every((m) => m.source === 'recommended' && !m.installed && m.download === null)).toBe(true);
  });

  it('downloads_embedding_models_into_their_folder', async () => {
    const bytes = Buffer.from('GGUF' + 'e'.repeat(1_000));
    const tiny: EmbeddingModelEntry = {
      ...granite,
      id: 'tiny-embed',
      file: 'Tiny-Embed.gguf',
      sha256: createHash('sha256').update(bytes).digest('hex'),
      sizeBytes: bytes.length,
    };
    const urls: string[] = [];
    const fetch = (async (url: string) => {
      urls.push(url);
      return new Response(url.includes('evil') ? null : new Uint8Array(bytes), { status: 200 });
    }) as unknown as typeof globalThis.fetch;
    const dir = tmp();
    const statfs = async () => ({ bavail: 10n ** 12n, bsize: 1n });
    const store = new LocalModelStore(dir, { fetch, statfs, catalog: [], embeddingCatalog: [tiny] });
    await store.download({ id: 'tiny-embed' });
    expect(readFileSync(join(dir, EMBEDDING_SUBDIR, tiny.file))).toEqual(bytes);
    expect(existsSync(join(dir, 'llm', tiny.file))).toBe(false);
    expect(urls).toEqual([`https://huggingface.co/${tiny.repo}/resolve/${tiny.revision}/${tiny.file}`]);
    expect(store.library(hw, { profile: 'auto', override: null }).find((m) => m.id === 'tiny-embed')).toMatchObject({ installed: true });
    // Embedding models are never offered for the agent's roles.
    expect(store.installed()).toEqual([]);
    // Wrong content: refused, nothing left behind.
    const bad = new LocalModelStore(tmp(), { fetch, statfs, catalog: [], embeddingCatalog: [{ ...tiny, sha256: 'f'.repeat(64) }] });
    await expect(bad.download({ id: 'tiny-embed' })).rejects.toMatchObject({ code: 'checksum_mismatch' });
    // Disk space is checked on the embedding folder.
    const dirs: string[] = [];
    const full = new LocalModelStore(tmp(), {
      fetch,
      statfs: async (d) => (dirs.push(d), { bavail: 10n, bsize: 1n }),
      catalog: [],
      embeddingCatalog: [tiny],
    });
    await expect(full.download({ id: 'tiny-embed' })).rejects.toMatchObject({ code: 'disk_full' });
    expect(dirs.every((d) => d === full.embeddingDir)).toBe(true);
    expect(await store.delete('tiny-embed')).toBe(true);
    expect(existsSync(join(dir, EMBEDDING_SUBDIR, tiny.file))).toBe(false);
  });
});

describe.skipIf(!process.env.IFA_EMBED_DIR)('real_embedding_smoke', () => {
  it('meaning_is_closer_than_unrelated_text', async () => {
    const modelsDir = tmp();
    mkdirSync(join(modelsDir, EMBEDDING_SUBDIR));
    const { symlinkSync } = await import('node:fs');
    symlinkSync(join(process.env.IFA_EMBED_DIR!, granite.file), join(modelsDir, EMBEDDING_SUBDIR, granite.file));
    const embedder = new LocalEmbedder({ modelsDir, entry: granite, hardware: hw, onBattery: () => false });
    const [q] = await embedder.embed(['Réunion avec Awa demain'], 'query');
    const [near, far] = await embedder.embed(['rendez-vous avec Awa', 'météo à Paris'], 'document');
    const dot = (x: Float32Array, y: Float32Array) => x.reduce((s, v, i) => s + v * y[i]!, 0);
    expect(dot(q!, near!)).toBeGreaterThan(dot(q!, far!));
    await embedder.unload();
  }, 120_000);
});
