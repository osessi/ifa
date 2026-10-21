import { existsSync } from 'node:fs';
import { join } from 'node:path';
import type { HardwareInfo } from '@ifa/protocol';
import { log } from '../../log.js';
import { BackendCrashError, type LlamaBackend, type LoadedEmbedding, type LoadEmbeddingOptions } from '../../models/local/backend.js';
import { metalUsable, ON_DEMAND_IDLE_MS } from '../../models/local/tiers.js';
import { workerBackend } from '../../models/local/worker-client.js';
import { EMBED_MAX_CHARS, EMBED_MAX_TEXTS } from '../../models/local/worker-protocol.js';
import { ModelError } from '../../models/types.js';
import { EMBEDDING_SUBDIR, type EmbeddingModelEntry } from './models.js';

export interface Embedder {
  readonly modelId: string;
  readonly dim: number;
  /** `absent`: no file (or stopped twice); `idle`: file present, not loaded. */
  state(): 'absent' | 'idle' | 'loading' | 'ready';
  /** L2-normalised vectors, one per text. */
  embed(texts: string[], purpose: 'query' | 'document', signal?: AbortSignal): Promise<Float32Array[]>;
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

/**
 * Embedding model in its own low-priority worker process (empty env, validated output), loaded
 * on the first `embed` and unloaded after `idleMs` without a call. Never downloads anything.
 * A crash: `absent` until the next `embed`, which restarts once; a second crash: `absent` for
 * the session.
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
    if (this.stopped || !existsSync(this.modelPath)) return 'absent';
    return 'idle';
  }

  async embed(texts: string[], purpose: 'query' | 'document', signal?: AbortSignal): Promise<Float32Array[]> {
    signal?.throwIfAborted();
    if (texts.length === 0) return [];
    const prefix = purpose === 'query' ? this.entry.queryPrefix : this.entry.documentPrefix;
    const inputs = texts.map((t) => prefix + t.slice(0, EMBED_MAX_CHARS - prefix.length));
    this.active++;
    this.clearIdle();
    try {
      const out: Float32Array[] = [];
      for (let i = 0; i < inputs.length; i += EMBED_MAX_TEXTS) {
        for (const v of await this.embedBatch(inputs.slice(i, i + EMBED_MAX_TEXTS), signal)) {
          if (v.length !== this.dim) throw new ModelError('provider', `embedding of ${v.length} dimensions, ${this.dim} expected`);
          out.push(l2normalize(v));
        }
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
    try {
      return await model.embed(texts, signal);
    } catch (e) {
      if (signal?.aborted) throw signal.reason ?? e;
      if (e instanceof BackendCrashError) {
        if (this.loaded === model) this.onCrash(e.counts);
        throw new ModelError('provider', `embedding worker stopped: ${e.message}`);
      }
      throw e instanceof ModelError ? e : new ModelError('provider', `embedding: ${String((e as Error)?.message ?? e)}`);
    }
  }

  private ensureLoaded(): Promise<LoadedEmbedding> {
    if (this.loaded) return Promise.resolve(this.loaded);
    if (this.loading) return this.loading;
    if (this.crashes >= 2) return Promise.reject(new ModelError('provider', 'embedding model unavailable (stopped twice)'));
    if (!existsSync(this.modelPath)) return Promise.reject(new ModelError('provider', 'embedding model absent: download it in the settings'));
    const loadEmbedding = this.backend.loadEmbedding?.bind(this.backend);
    if (!loadEmbedding) return Promise.reject(new ModelError('provider', 'backend without embeddings'));
    this.loading = loadEmbedding(this.loadOptions())
      .then((model) => {
        this.loaded = model;
        this.stopped = false;
        return model;
      })
      .catch((e: unknown) => {
        if (e instanceof BackendCrashError) this.onCrash(e.counts);
        throw e instanceof ModelError ? e : new ModelError('provider', `embedding model failed to load: ${String((e as Error)?.message ?? e)}`);
      })
      .finally(() => {
        this.loading = null;
      });
    return this.loading;
  }

  private loadOptions(): LoadEmbeddingOptions {
    const metal = metalUsable(this.hardware);
    return {
      modelPath: this.modelPath,
      gpu: metal ? 'metal' : false,
      gpuLayers: metal ? 'auto' : 0,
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
      if (this.active === 0) void this.unload().catch((e: unknown) => log.warn('embedding unload:', e));
    }, this.idleMs);
    this.idleTimer.unref?.();
  }
}
