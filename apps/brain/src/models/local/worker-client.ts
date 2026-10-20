import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { dirname } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import type { ChatHistoryItem } from 'node-llama-cpp';
import { log } from '../../log.js';
import { BackendCrashError, type ChatLike, type ChatResponse, type GenerateOptions, type LlamaBackend, type LoadedModel } from './backend.js';
import type { GenerateResult, WorkerMessage, WorkerRequest } from './worker-protocol.js';

declare const __IFA_BUNDLED__: boolean | undefined;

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
    createInterface({ input: this.child.stdout, crlfDelay: Infinity }).on('line', (line) => this.onLine(line));
    createInterface({ input: this.child.stderr, crlfDelay: Infinity }).on('line', (line) => log.warn(`modèle local : ${line}`));
    this.child.stdin.on('error', () => {});
  }

  private onLine(line: string): void {
    let message: WorkerMessage;
    try {
      message = JSON.parse(line) as WorkerMessage;
    } catch {
      log.warn('modèle local : réponse illisible');
      return;
    }
    const pending = this.pending.get(message.id);
    if (!pending) return;
    if ('text' in message) {
      pending.onText?.(message.text);
      return;
    }
    this.pending.delete(message.id);
    if ('result' in message) pending.resolve(message.result);
    else pending.reject(Object.assign(new Error(message.error.message), { aborted: message.error.aborted }));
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

  kill(reason: string): void {
    this.fail(new BackendCrashError(reason));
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
        grace = setTimeout(() => this.kill('le modèle local ne s’arrête pas'), this.opts.cancelGraceMs);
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
      if (!this.dead) this.kill('arrêt');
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
          const result = (await worker.call(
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
            o.onTextChunk,
          )) as GenerateResult;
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
      };
    },
  };
}
