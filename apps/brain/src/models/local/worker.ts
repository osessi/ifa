/**
 * Processus du modèle local (« llm worker »), lancé par le cerveau avec un environnement vide :
 * aucun secret (ni clé de la base, ni clé d'API) n'y entre. Lui seul charge un GGUF (fichier
 * non fiable) avec llama.cpp. Requêtes sur stdin, réponses sur stdout (une ligne JSON chacune) ;
 * tout journal va sur stderr. Stdin fermé (cerveau parti) : il s'arrête.
 */
import { createInterface } from 'node:readline';
import type { ChatHistoryItem } from 'node-llama-cpp';
import type { ChatLike, ChatResponse, GenerateOptions, LoadEmbeddingOptions, LoadedModel, LoadOptions } from './backend.js';
import { encodeVector, type GenerateResult, type WorkerMessage, type WorkerRequest } from './worker-protocol.js';

// Stdout est réservé au protocole.
const toStderr = (...args: unknown[]) => process.stderr.write(`${args.map(String).join(' ')}\n`);
console.log = toStderr;
console.info = toStderr;
console.warn = toStderr;
console.debug = toStderr;

const send = (message: WorkerMessage) => process.stdout.write(`${JSON.stringify(message)}\n`);

/** llama.cpp par node-llama-cpp : binaire précompilé de la plate-forme, jamais compilé ni téléchargé. */
async function llamaFor(gpu: 'metal' | 'vulkan' | false) {
  const { getLlama, LlamaLogLevel } = await import('node-llama-cpp');
  return getLlama({
    gpu,
    build: 'never',
    skipDownload: true,
    progressLogs: false,
    logLevel: LlamaLogLevel.warn,
    logger: (_level, message) => toStderr(`llama.cpp: ${message}`),
  });
}

async function loadModel({ modelPath, gpu, gpuLayers, contextSize, threads, sequences }: LoadOptions): Promise<LoadedModel> {
  const { LlamaChat, resolveChatWrapper } = await import('node-llama-cpp');
  const llama = await llamaFor(gpu);
  try {
    const model = await llama.loadModel({ modelPath, gpuLayers });
    const context = await model.createContext({ contextSize, threads, sequences });
    // Qwen3 : raisonnement désactivé (gabarit Qwen de node-llama-cpp) ; autres modèles : gabarit détecté.
    const chatWrapper = resolveChatWrapper(model, { customWrapperSettings: { qwen: { thoughts: 'discourage' } } });
    const chats = [0, 1].map(() => {
      const sequence = context.getSequence();
      const chat = new LlamaChat({ contextSequence: sequence, chatWrapper });
      return {
        generateResponse: (history: ChatHistoryItem[], options: GenerateOptions) =>
          chat.generateResponse(history, options as Parameters<typeof chat.generateResponse>[1]) as Promise<ChatResponse>,
        tokens: () => ({ input: sequence.tokenMeter.usedInputTokens, output: sequence.tokenMeter.usedOutputTokens }),
      } satisfies ChatLike;
    });
    return {
      chat: (index) => chats[index]!,
      grammar: (gbnf) => llama.createGrammar({ grammar: gbnf }),
      async dispose() {
        await context.dispose();
        await model.dispose();
        await llama.dispose();
      },
    };
  } catch (e) {
    await llama.dispose().catch(() => {});
    throw e;
  }
}

interface Embedding {
  embed(text: string): Promise<readonly number[]>;
  dispose(): Promise<void>;
}

async function loadEmbedding({ modelPath, gpu, gpuLayers, contextSize, threads }: LoadEmbeddingOptions): Promise<Embedding> {
  const llama = await llamaFor(gpu);
  try {
    const model = await llama.loadModel({ modelPath, gpuLayers });
    const context = await model.createEmbeddingContext({ contextSize, threads });
    return {
      async embed(text) {
        // Cut to the context, leaving room for the begin/end tokens: llama.cpp refuses longer input.
        const tokens = model.tokenize(text).slice(0, contextSize - 3);
        return (await context.getEmbeddingFor(tokens)).vector;
      },
      async dispose() {
        await context.dispose();
        await model.dispose();
        await llama.dispose();
      },
    };
  } catch (e) {
    await llama.dispose().catch(() => {});
    throw e;
  }
}

let loaded: LoadedModel | null = null;
let embedding: Embedding | null = null;
const grammars = new Map<string, Promise<unknown>>();
const running = new Map<number, AbortController>();

/** Réponse réduite à ce que le cerveau lit (sérialisable). */
const plain = (r: ChatResponse): ChatResponse => ({
  response: r.response,
  functionCalls: r.functionCalls?.map((c) => ({ functionName: c.functionName, params: c.params })),
  lastEvaluation: { cleanHistory: r.lastEvaluation.cleanHistory, contextWindow: r.lastEvaluation.contextWindow },
  metadata: { stopReason: r.metadata.stopReason },
});

async function handle(request: WorkerRequest): Promise<void> {
  switch (request.op) {
    case 'load': {
      if (loaded) await loaded.dispose();
      loaded = null;
      grammars.clear();
      loaded = await loadModel(request.options);
      send({ id: request.id, result: {} });
      return;
    }
    case 'generate': {
      if (!loaded) throw new Error('aucun modèle chargé');
      const model = loaded;
      const controller = new AbortController();
      running.set(request.id, controller);
      try {
        const { grammar: gbnf, stream, ...options } = request.options;
        let grammar: unknown;
        if (gbnf !== undefined) {
          let compiled = grammars.get(gbnf);
          if (!compiled) {
            compiled = model.grammar(gbnf);
            grammars.set(gbnf, compiled);
          }
          grammar = await compiled;
        }
        const chat = model.chat(request.sequence);
        const response = await chat.generateResponse(request.history, {
          ...options,
          grammar,
          signal: controller.signal,
          onTextChunk: stream ? (text) => send({ id: request.id, text }) : undefined,
        });
        const result: GenerateResult = { response: plain(response), tokens: chat.tokens?.() ?? null };
        send({ id: request.id, result });
      } catch (e) {
        send({ id: request.id, error: { message: String((e as Error)?.message ?? e), aborted: controller.signal.aborted } });
      } finally {
        running.delete(request.id);
      }
      return;
    }
    case 'load_embedding': {
      await embedding?.dispose();
      embedding = null;
      embedding = await loadEmbedding(request.options);
      send({ id: request.id, result: {} });
      return;
    }
    case 'embed': {
      if (!embedding) throw new Error('no embedding model loaded');
      const controller = new AbortController();
      running.set(request.id, controller);
      try {
        const vectors: string[] = [];
        for (const text of request.texts) {
          controller.signal.throwIfAborted();
          vectors.push(encodeVector(await embedding.embed(text)));
        }
        send({ id: request.id, result: { vectors } });
      } catch (e) {
        send({ id: request.id, error: { message: String((e as Error)?.message ?? e), aborted: controller.signal.aborted } });
      } finally {
        running.delete(request.id);
      }
      return;
    }
    case 'cancel':
      running.get(request.target)?.abort();
      return;
    case 'dispose':
      await shutdown();
      send({ id: request.id, result: {} });
      process.exit(0);
  }
}

async function shutdown(): Promise<void> {
  for (const controller of running.values()) controller.abort();
  const model = loaded;
  const embedder = embedding;
  loaded = null;
  embedding = null;
  await model?.dispose().catch(() => {});
  await embedder?.dispose().catch(() => {});
}

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on('line', (line) => {
  let request: WorkerRequest;
  try {
    request = JSON.parse(line) as WorkerRequest;
  } catch {
    toStderr('requête illisible');
    return;
  }
  handle(request).catch((e: unknown) => {
    send({ id: request.id, error: { message: String((e as Error)?.message ?? e), aborted: false } });
  });
});
lines.on('close', () => {
  void shutdown().finally(() => process.exit(0));
});
