import { statSync } from 'node:fs';
import { join } from 'node:path';
import type { HardwareInfo } from '@ifa/protocol';
import { log } from '../../log.js';
import { BackendCrashError, type LlamaBackend, type LoadedEmbedding, type LoadEmbeddingOptions } from '../../models/local/backend.js';
import { ON_DEMAND_IDLE_MS } from '../../models/local/tiers.js';
import { gpuBackend } from '../../platform.js';
import { workerBackend } from '../../models/local/worker-client.js';
import { EMBED_MAX_CHARS, EMBED_MAX_TEXTS } from '../../models/local/worker-protocol.js';
import { ModelError } from '../../models/types.js';
import { EMBEDDING_SUBDIR, type EmbeddingModelEntry } from './models.js';

export interface Embedder {
  readonly modelId: string;
  readonly dim: number;
  /** `absent`: no usable file (missing, wrong size, failed to load) or stopped; `idle`: file present, not loaded. */
  state(): 'absent' | 'idle' | 'loading' | 'ready';
  /**
   * L2-normalised vectors, one per text; `null` for an empty or whitespace-only text (never sent
   * to the model: it has no meaning to index).
   */
  embed(texts: string[], purpose: 'query' | 'document', signal?: AbortSignal): Promise<(Float32Array | null)[]>;
  unload(): Promise<void>;
}

export interface LocalEmbedderOptions {
  modelsDir: string;
  entry: EmbeddingModelEntry;
  hardware: HardwareInfo;
  /** Read at each load: 2 threads on battery. */
  onBattery: () => boolean;
  backend?: LlamaBackend;
  idleMs?: number;
}

/** Unit length (a zero vector stays zero). */
export function l2normalize(v: Float32Array): Float32Array {
  let sum = 0;
  for (const x of v) sum += x * x;
  const norm = Math.sqrt(sum);
  return norm > 0 ? v.map((x) => x / norm) : v;
}

/** First `max` UTF-16 units of `s`, never ending on half a surrogate pair. */
function cut(s: string, max: number): string {
  const head = s.slice(0, max);
  return /[\uD800-\uDBFF]$/.test(head) ? head.slice(0, -1) : head;
}

/**
 * Embedding model in its own low-priority worker process (empty env, validated output), loaded
 * on the first `embed` and unloaded after `idleMs` without a call. Never downloads anything.
 * Only a file of the table's size is loaded; a file that fails to load is not tried again
 * until it changes. A crash, or vectors of the wrong dimension or zero length: `absent` until
 * the next `embed`, which restarts once; a second one: `absent` for the session.
 */
export class LocalEmbedder implements Embedder {
  readonly modelId: string;
  readonly dim: number;
  private readonly entry: EmbeddingModelEntry;
  private readonly modelPath: string;
  private readonly hardware: HardwareInfo;
  private readonly onBattery: () => boolean;
  private readonly backend: LlamaBackend;
  private readonly idleMs: number;
  private loaded: LoadedEmbedding | null = null;
  private loading: Promise<LoadedEmbedding> | null = null;
  private idleTimer: ReturnType<typeof setTimeout> | null = null;
  private active = 0;
  private crashes = 0;
  /** Stopped since the last successful load. */
  private stopped = false;
  /** Stamp (`fileStamp`) of a file that failed to load. */
  private badFile: string | null = null;

  constructor(opts: LocalEmbedderOptions) {
    this.entry = opts.entry;
    this.modelId = opts.entry.id;
    this.dim = opts.entry.dim;
    this.modelPath = join(opts.modelsDir, EMBEDDING_SUBDIR, opts.entry.file);
    this.hardware = opts.hardware;
    this.onBattery = opts.onBattery;
    this.backend = opts.backend ?? workerBackend({ lowPriority: true });
    this.idleMs = opts.idleMs ?? ON_DEMAND_IDLE_MS;
  }

  state(): 'absent' | 'idle' | 'loading' | 'ready' {
    if (this.loading) return 'loading';
    if (this.loaded) return 'ready';
    const stamp = this.fileStamp();
    if (this.stopped || stamp === null || stamp === this.badFile) return 'absent';
    return 'idle';
  }

  /** Size and modification time of the model file; `null` if missing or not the table's size. */
  private fileStamp(): string | null {
    try {
      const s = statSync(this.modelPath);
      return s.isFile() && s.size === this.entry.sizeBytes ? `${s.size}:${s.mtimeMs}` : null;
    } catch {
      return null;
    }
  }

  async embed(texts: string[], purpose: 'query' | 'document', signal?: AbortSignal): Promise<(Float32Array | null)[]> {
    signal?.throwIfAborted();
    const out: (Float32Array | null)[] = texts.map(() => null);
    const todo = texts.flatMap((t, i) => (t.trim() ? [i] : []));
    if (todo.length === 0) return out;
    const prefix = purpose === 'query' ? this.entry.queryPrefix : this.entry.documentPrefix;
    this.active++;
    this.clearIdle();
    try {
      for (let start = 0; start < todo.length; start += EMBED_MAX_TEXTS) {
        const batch = todo.slice(start, start + EMBED_MAX_TEXTS);
        const vectors = await this.embedBatch(
          batch.map((i) => prefix + cut(texts[i]!, EMBED_MAX_CHARS - prefix.length)),
          signal,
        );
        batch.forEach((i, k) => (out[i] = vectors[k]!));
      }
      return out;
    } finally {
      this.active--;
      this.armIdle();
    }
  }

  async unload(): Promise<void> {
    this.clearIdle();
    const pending = this.loading;
    if (pending) await pending.catch(() => {});
    const model = this.loaded;
    this.loaded = null;
    if (model) await model.dispose();
  }

  private async embedBatch(texts: string[], signal?: AbortSignal): Promise<Float32Array[]> {
    let model = await this.ensureLoaded();
    if (model.alive?.() === false) {
      // Died while idle: restarted (an intended stop does not count).
      if (this.loaded === model) this.onCrash(model.deathCounts?.() ?? true);
      model = await this.ensureLoaded();
    }
    let vectors: Float32Array[];
    try {
      vectors = await model.embed(texts, signal);
    } catch (e) {
      if (signal?.aborted) throw signal.reason ?? e;
      if (e instanceof BackendCrashError) {
        if (this.loaded === model) this.onCrash(e.counts);
        throw new ModelError('provider', `embedding worker stopped: ${e.message}`);
      }
      throw e instanceof ModelError ? e : new ModelError('provider', `embedding: ${String((e as Error)?.message ?? e)}`);
    }
    const normalised = vectors.map((v) => (v.length === this.dim ? l2normalize(v) : null));
    if (normalised.some((v) => v === null || v.every((x) => x === 0))) {
      // Not this model's output: treated like a crash (worker stopped, counts in the budget).
      if (this.loaded === model) this.onCrash(true);
      throw new ModelError('provider', `embedding of the wrong dimension or zero length (${this.dim} expected)`);
    }
    return normalised as Float32Array[];
  }

  private ensureLoaded(): Promise<LoadedEmbedding> {
    if (this.loaded) return Promise.resolve(this.loaded);
    if (this.loading) return this.loading;
    if (this.crashes >= 2) return Promise.reject(new ModelError('provider', 'embedding model unavailable (stopped twice)'));
    const stamp = this.fileStamp();
    if (stamp === null) return Promise.reject(new ModelError('provider', 'embedding model absent: download it in the settings'));
    if (stamp === this.badFile) return Promise.reject(new ModelError('provider', 'embedding model file does not load: download it again'));
    const loadEmbedding = this.backend.loadEmbedding?.bind(this.backend);
    if (!loadEmbedding) return Promise.reject(new ModelError('provider', 'backend without embeddings'));
    this.loading = loadEmbedding(this.loadOptions())
      .then((model) => {
        this.loaded = model;
        this.stopped = false;
        return model;
      })
      .catch((e: unknown) => {
        // Not retried until the file changes (an intended stop of the worker excepted).
        if (!(e instanceof BackendCrashError && !e.counts)) this.badFile = stamp;
        throw e instanceof ModelError ? e : new ModelError('provider', `embedding model failed to load: ${String((e as Error)?.message ?? e)}`);
      })
      .finally(() => {
        this.loading = null;
      });
    return this.loading;
  }

  private loadOptions(): LoadEmbeddingOptions {
    const gpu = gpuBackend(this.hardware);
    return {
      modelPath: this.modelPath,
      gpu,
      gpuLayers: gpu ? 'auto' : 0,
      contextSize: this.entry.contextSize,
      threads: this.onBattery() ? 2 : Math.min(4, Math.max(1, Math.floor(this.hardware.physicalCores / 2))),
    };
  }

  private onCrash(counts: boolean): void {
    const model = this.loaded;
    this.loaded = null;
    this.clearIdle();
    void model?.dispose().catch(() => {});
    this.stopped = true;
    if (counts) this.crashes++;
  }

  private clearIdle(): void {
    if (this.idleTimer) clearTimeout(this.idleTimer);
    this.idleTimer = null;
  }

  private armIdle(): void {
    if (this.active > 0 || !this.loaded) return;
    this.clearIdle();
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null;
      if (this.active === 0) void this.unload().catch((e: unknown) => log.warn('embedding unload:', e instanceof Error ? e.name : 'error'));
    }, this.idleMs);
    this.idleTimer.unref?.();
  }
}
