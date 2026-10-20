import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { dirname } from 'node:path';
import type { Readable } from 'node:stream';
import { fileURLToPath } from 'node:url';
import type { ChatHistoryItem } from 'node-llama-cpp';
import { z } from 'zod';
import { log } from '../../log.js';
import { BackendCrashError, type ChatLike, type ChatResponse, type GenerateOptions, type LlamaBackend, type LoadedModel } from './backend.js';
import type { GenerateResult, WorkerMessage, WorkerRequest } from './worker-protocol.js';

declare const __IFA_BUNDLED__: boolean | undefined;

/** Taille maximale d'une ligne venant du processus du modèle. */
export const WORKER_MAX_LINE_BYTES = 1024 * 1024;
/** Texte diffusé au plus par génération. */
export const WORKER_MAX_STREAMED_CHARS = 256 * 1024;

// La sortie du processus n'est pas fiable (il lit un GGUF quelconque) : tout est vérifié.
const messageSchema = z.union([
  z.object({ id: z.number().int().positive(), text: z.string() }).strict(),
  z.object({ id: z.number().int().positive(), result: z.record(z.string(), z.unknown()) }).strict(),
  z.object({ id: z.number().int().positive(), error: z.object({ message: z.string().max(10_000), aborted: z.boolean() }).strict() }).strict(),
]);
const historySchema = z.array(z.record(z.string(), z.unknown()));
const generateResultSchema = z.object({
  response: z.object({
    response: z.string(),
    functionCalls: z.array(z.object({ functionName: z.string().max(64), params: z.unknown() })).optional(),
    lastEvaluation: z.object({ cleanHistory: historySchema, contextWindow: historySchema }),
    metadata: z.object({ stopReason: z.string() }),
  }),
  tokens: z.object({ input: z.number().nonnegative(), output: z.number().nonnegative() }).nullable(),
});

/** Découpe un flux en lignes ; une ligne trop longue appelle `onOverflow` et est abandonnée. */
function splitLines(stream: Readable, onLine: (line: string) => void, onOverflow: () => void): void {
  let chunks: Buffer[] = [];
  let size = 0;
  let overflowed = false;
  stream.on('data', (data: Buffer) => {
    let start = 0;
    for (let i = data.indexOf(10); i >= 0; i = data.indexOf(10, start)) {
      const piece = data.subarray(start, i);
      if (!overflowed && size + piece.length <= WORKER_MAX_LINE_BYTES) onLine(Buffer.concat([...chunks, piece]).toString('utf8'));
      else if (!overflowed) onOverflow();
      chunks = [];
      size = 0;
      overflowed = false;
      start = i + 1;
    }
    const rest = data.subarray(start);
    if (overflowed) return;
    if (size + rest.length > WORKER_MAX_LINE_BYTES) {
      overflowed = true;
      chunks = [];
      size = 0;
      onOverflow();
      return;
    }
    if (rest.length > 0) {
      chunks.push(rest);
      size += rest.length;
    }
  });
}

export interface WorkerOptions {
  /** Défaut : le Node qui fait tourner le cerveau. */
  command?: string;
  /** Défaut : `llm-worker.mjs` à côté du paquet, ou `worker.ts` par tsx en développement. */
  args?: string[];
  cwd?: string;
  /** Délai de chargement du modèle (défaut 120 s). */
  loadTimeoutMs?: number;
  /** Délai d'une génération (défaut 120 s). */
  generateTimeoutMs?: number;
  /** Délai laissé au processus pour s'arrêter après une annulation (défaut 5 s), sinon il est tué. */
  cancelGraceMs?: number;
}

function defaultLaunch(): { args: string[]; cwd: string } {
  const bundled = typeof __IFA_BUNDLED__ !== 'undefined' && __IFA_BUNDLED__;
  if (bundled) {
    const entry = fileURLToPath(new URL('./llm-worker.mjs', import.meta.url));
    return { args: [entry], cwd: dirname(entry) };
  }
  // Développement et tests : source TypeScript par tsx, résolu depuis le paquet du cerveau.
  return {
    args: ['--import', 'tsx', fileURLToPath(new URL('./worker.ts', import.meta.url))],
    cwd: fileURLToPath(new URL('../../../', import.meta.url)),
  };
}

/** Requête sans identifiant (distribué sur l'union). */
type RequestBody = WorkerRequest extends infer R ? (R extends { op: 'load' | 'generate' | 'dispose' } ? Omit<R, 'id'> : never) : never;

interface Pending {
  resolve(value: unknown): void;
  reject(error: Error): void;
  onText?: (text: string) => void;
}

/** Un processus du modèle local, lancé avec un environnement vide. */
class WorkerProcess {
  private readonly child: ChildProcessWithoutNullStreams;
  private readonly pending = new Map<number, Pending>();
  private nextId = 0;
  private dead: BackendCrashError | null = null;
  readonly exited: Promise<void>;

  constructor(private readonly opts: Required<Omit<WorkerOptions, 'command' | 'args' | 'cwd'>> & { command: string; args: string[]; cwd: string }) {
    // Environnement vide : aucun secret, aucune variable du cerveau.
    this.child = spawn(opts.command, opts.args, { cwd: opts.cwd, env: {}, stdio: ['pipe', 'pipe', 'pipe'] });
    this.exited = new Promise((resolve) => {
      this.child.once('exit', (code, signal) => {
        this.fail(new BackendCrashError(`processus du modèle local arrêté (${signal ?? code})`));
        resolve();
      });
      this.child.once('error', (e) => {
        this.fail(new BackendCrashError(`processus du modèle local impossible à lancer : ${e.message}`));
        resolve();
      });
    });
    splitLines(
      this.child.stdout,
      (line) => this.onLine(line),
      () => this.violation('ligne trop longue'),
    );
    splitLines(
      this.child.stderr,
      (line) => log.warn(`modèle local : ${line.slice(0, 2_000)}`),
      () => {},
    );
    this.child.stdin.on('error', () => {});
  }

  private onLine(line: string): void {
    try {
      let raw: unknown;
      try {
        raw = JSON.parse(line);
      } catch {
        return this.violation('réponse illisible');
      }
      const parsed = messageSchema.safeParse(raw);
      if (!parsed.success) return this.violation('réponse non conforme');
      const message = parsed.data;
      // Réponse tardive à une requête annulée : ignorée.
      const pending = this.pending.get(message.id);
      if (!pending) return;
      if ('text' in message) {
        pending.onText?.(message.text);
        return;
      }
      this.pending.delete(message.id);
      if ('result' in message) pending.resolve(message.result);
      else pending.reject(Object.assign(new Error(message.error.message), { aborted: message.error.aborted }));
    } catch (e) {
      this.violation(`réponse non traitée : ${String((e as Error)?.message ?? e)}`);
    }
  }

  /** Sortie non conforme : le processus est tué, compté comme un plantage. */
  violation(reason: string): void {
    log.warn(`modèle local : ${reason}, processus arrêté`);
    this.kill(`sortie du modèle local refusée (${reason})`);
  }

  get alive(): boolean {
    return this.dead === null;
  }

  get deathCounts(): boolean | null {
    return this.dead?.counts ?? null;
  }

  private fail(error: BackendCrashError): void {
    if (this.dead) return;
    this.dead = error;
    for (const p of this.pending.values()) p.reject(error);
    this.pending.clear();
  }

  private send(request: WorkerRequest): void {
    this.child.stdin.write(`${JSON.stringify(request)}\n`);
  }

  kill(reason: string, counts = true): void {
    this.fail(new BackendCrashError(reason, counts));
    this.child.kill('SIGKILL');
  }

  /**
   * Requête avec délai : au-delà, le processus est tué (il ne répond plus). Annulation : la
   * requête est rejetée tout de suite et le processus a `cancelGraceMs` pour s'arrêter.
   */
  call(request: RequestBody, timeoutMs: number, signal?: AbortSignal, onText?: (t: string) => void): Promise<unknown> {
    if (this.dead) return Promise.reject(this.dead);
    if (signal?.aborted) return Promise.reject(signal.reason);
    const id = ++this.nextId;
    return new Promise((resolve, reject) => {
      let grace: ReturnType<typeof setTimeout> | undefined;
      const timer = setTimeout(() => this.kill('délai du modèle local dépassé'), timeoutMs);
      const onAbort = () => {
        this.send({ id: ++this.nextId, op: 'cancel', target: id });
        // Ne s'arrête pas : tué, puis relancé à la demande suivante sans compter comme un plantage.
        grace = setTimeout(() => this.kill('le modèle local ne s’arrête pas', false), this.opts.cancelGraceMs);
        reject(signal!.reason);
      };
      signal?.addEventListener('abort', onAbort, { once: true });
      const settle = () => {
        clearTimeout(timer);
        signal?.removeEventListener('abort', onAbort);
      };
      this.pending.set(id, {
        resolve: (v) => {
          settle();
          clearTimeout(grace);
          resolve(v);
        },
        reject: (e) => {
          settle();
          clearTimeout(grace);
          reject(e);
        },
        onText,
      });
      this.send({ ...request, id } as WorkerRequest);
    });
  }

  async dispose(): Promise<void> {
    if (!this.dead) {
      await this.call({ op: 'dispose' }, this.opts.cancelGraceMs).catch(() => {});
      if (!this.dead) this.kill('arrêt', false);
    }
    this.child.kill('SIGKILL');
    await this.exited;
  }
}

/**
 * Moteur du modèle local dans un processus séparé : chaque chargement lance un processus, qui
 * lit le GGUF et fait tourner llama.cpp ; le cerveau ne lui transmet que la conversation.
 */
export function workerBackend(options: WorkerOptions = {}): LlamaBackend {
  const launch = options.args ? { args: options.args, cwd: options.cwd ?? process.cwd() } : defaultLaunch();
  const opts = {
    command: options.command ?? process.execPath,
    args: launch.args,
    cwd: options.cwd ?? launch.cwd,
    loadTimeoutMs: options.loadTimeoutMs ?? 120_000,
    generateTimeoutMs: options.generateTimeoutMs ?? 120_000,
    cancelGraceMs: options.cancelGraceMs ?? 5_000,
  };
  return {
    async load(loadOptions): Promise<LoadedModel> {
      const worker = new WorkerProcess(opts);
      try {
        await worker.call({ op: 'load', options: loadOptions }, opts.loadTimeoutMs);
      } catch (e) {
        await worker.dispose();
        throw e;
      }
      const tokens: ({ input: number; output: number } | null)[] = [null, null];
      const chat = (sequence: 0 | 1): ChatLike => ({
        async generateResponse(history: ChatHistoryItem[], o: GenerateOptions): Promise<ChatResponse> {
          let streamed = 0;
          const onText =
            o.onTextChunk &&
            ((text: string) => {
              streamed += text.length;
              if (streamed > WORKER_MAX_STREAMED_CHARS) return worker.violation('texte diffusé trop long');
              o.onTextChunk!(text);
            });
          const raw = await worker.call(
            {
              op: 'generate',
              sequence,
              history,
              options: {
                functions: o.functions,
                grammar: (o.grammar as { gbnf?: string } | undefined)?.gbnf,
                maxTokens: o.maxTokens,
                lastEvaluationContextWindow: o.lastEvaluationContextWindow,
                stream: o.onTextChunk !== undefined,
              },
            },
            opts.generateTimeoutMs,
            o.signal,
            onText,
          );
          const parsed = generateResultSchema.safeParse(raw);
          if (!parsed.success) {
            worker.violation('résultat non conforme');
            throw new BackendCrashError('résultat du modèle local non conforme');
          }
          const result = parsed.data as GenerateResult;
          tokens[sequence] = result.tokens;
          return result.response;
        },
        tokens: () => tokens[sequence] ?? { input: 0, output: 0 },
      });
      const chats = [chat(0), chat(1)] as const;
      return {
        chat: (sequence) => chats[sequence],
        // Compilée dans le processus du modèle (cache par texte).
        grammar: async (gbnf) => ({ gbnf }),
        dispose: () => worker.dispose(),
        alive: () => worker.alive,
        deathCounts: () => worker.deathCounts,
      };
    },
  };
}
