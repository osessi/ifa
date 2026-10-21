import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HardwareInfo } from '@ifa/protocol';
import { LocalLlama, toGbnfSchema, type ChatLike, type GenerateOptions, type LlamaBackend, type LoadOptions } from '../src/models/local/llama.js';
import { classify, CLASSIFY_MAX_TOKENS, CLASSIFY_TIMEOUT_MS, ROUTE_GBNF } from '../src/models/local/classifier.js';
import { localModelFor } from '../src/models/local/tiers.js';
import { ModelError, type CompleteRequest, type ToolDef } from '../src/models/types.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();

const APPS_OPEN: ToolDef = {
  name: 'apps_open',
  description: 'Ouvre une application installée par son nom.',
  parameters: {
    type: 'object',
    properties: { name: { type: 'string', minLength: 1, maxLength: 64, description: 'Nom' } },
    required: ['name'],
  },
};
const VOLUME: ToolDef = {
  name: 'system_volume',
  description: 'Volume',
  parameters: {
    type: 'object',
    properties: {
      action: { type: 'string', enum: ['get', 'set'] },
      level: { type: 'integer', minimum: 0, maximum: 100, description: 'Niveau' },
    },
    required: ['action'],
  },
};

type Response = Awaited<ReturnType<ChatLike['generateResponse']>>;

/** Faux `LlamaChat` : rend les réponses scriptées et garde chaque appel. */
function fakeBackend(script: { agent?: Response[]; classifier?: Response[]; delayMs?: number; loadMs?: number } = {}) {
  const calls: { sequence: 0 | 1; history: unknown[]; options: GenerateOptions }[] = [];
  const loads: LoadOptions[] = [];
  let disposed = 0;
  const grammars: string[] = [];
  const chat = (sequence: 0 | 1): ChatLike => ({
    async generateResponse(history, options) {
      calls.push({ sequence, history: structuredClone(history), options });
      if (script.delayMs) {
        await new Promise((resolve, reject) => {
          const t = setTimeout(resolve, script.delayMs);
          options.signal?.addEventListener('abort', () => {
            clearTimeout(t);
            reject(options.signal!.reason);
          });
        });
      }
      const queue = sequence === 0 ? script.agent : script.classifier;
      const next = queue?.shift();
      if (!next) throw new Error('script vide');
      return next;
    },
  });
  const backend: LlamaBackend = {
    async load(opts) {
      loads.push(opts);
      if (script.loadMs) await new Promise((r) => setTimeout(r, script.loadMs));
      return {
        chat,
        async grammar(gbnf) {
          grammars.push(gbnf);
          return { gbnf };
        },
        async dispose() {
          disposed++;
        },
      };
    },
  };
  return { backend, calls, loads, grammars, disposed: () => disposed };
}

const reply = (over: Partial<Response> = {}): Response => ({
  response: '',
  functionCalls: [],
  lastEvaluation: { cleanHistory: [], contextWindow: [] },
  metadata: { stopReason: 'eogToken' },
  ...over,
});

const hw: HardwareInfo = {
  os: 'macos',
  arch: 'x86_64',
  appleSilicon: false,
  ramGb: 16,
  physicalCores: 4,
  gpu: 'none',
  vramGb: null,
  onBattery: false,
  cpuBrand: 'Intel',
};

function modelsDirWith(file?: string): string {
  const dir = tmp();
  mkdirSync(join(dir, 'llm'));
  if (file) writeFileSync(join(dir, 'llm', file), 'gguf');
  return dir;
}

const request = (over: Partial<CompleteRequest> = {}): CompleteRequest => ({
  system: 'Tu es Ifa.',
  messages: [{ role: 'user', content: 'ouvre la calculatrice' }],
  tools: [APPS_OPEN, VOLUME],
  signal: new AbortController().signal,
  maxOutputTokens: 256,
  ...over,
});

const cpuS = localModelFor('cpu-s');

afterEach(() => {
  vi.useRealTimers();
});

describe('LocalLlama', () => {
  it('retired_model_is_unloaded_and_never_loaded_again', async () => {
    const fake = fakeBackend({ agent: [reply({ response: 'Oui.' })] });
    const local = new LocalLlama({ modelsDir: modelsDirWith(cpuS.file), model: cpuS, tier: 'cpu-s', hardware: hw, residency: 'resident', backend: fake.backend });
    await local.load();
    await local.retire();
    expect(fake.disposed()).toBe(1);
    expect(local.state()).toBe('unavailable');
    await expect(local.load()).rejects.toMatchObject({ name: 'ModelError', code: 'provider' });
    await expect(local.complete(request())).rejects.toMatchObject({ name: 'ModelError', code: 'provider' });
    expect(fake.loads).toHaveLength(1);
  });

  it('retire_during_a_call_unloads_when_the_call_ends', async () => {
    const fake = fakeBackend({ agent: [reply({ response: 'Fini.' })], delayMs: 20 });
    const local = new LocalLlama({ modelsDir: modelsDirWith(cpuS.file), model: cpuS, tier: 'cpu-s', hardware: hw, residency: 'resident', backend: fake.backend });
    const pending = local.complete(request());
    await new Promise((r) => setTimeout(r, 5));
    await local.retire();
    expect(fake.disposed()).toBe(0);
    expect((await pending).text).toBe('Fini.');
    await vi.waitFor(() => expect(fake.disposed()).toBe(1));
    expect(fake.loads).toHaveLength(1);
  });

  it('retire_during_load_disposes_the_loaded_model', async () => {
    const fake = fakeBackend({ loadMs: 20 });
    const local = new LocalLlama({ modelsDir: modelsDirWith(cpuS.file), model: cpuS, tier: 'cpu-s', hardware: hw, residency: 'resident', backend: fake.backend });
    const loading = local.load();
    await local.retire();
    await loading;
    expect(fake.disposed()).toBe(1);
    expect(fake.loads).toHaveLength(1);
  });

  it('local_model_returns_function_calls', async () => {
    const fake = fakeBackend({
      agent: [
        reply({
          response: '',
          functionCalls: [{ functionName: 'apps_open', params: { name: 'Calculatrice' }, raw: [] }],
          metadata: { stopReason: 'functionCalls' },
        }),
      ],
    });
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    expect(local).toMatchObject({ kind: 'local', online: false, provider: 'local', modelId: cpuS.id });
    const result = await local.complete(request());
    expect(result.toolCalls).toHaveLength(1);
    expect(result.toolCalls[0]).toMatchObject({ name: 'apps_open', args: { name: 'Calculatrice' } });
    expect(result.toolCalls[0]!.id).toMatch(/^local-/);
    expect(result.finish).toBe('tool_calls');
    // Contexte du palier, deux séquences, fils de calcul du processeur.
    expect(fake.loads).toEqual([
      { modelPath: join(local.modelsDir, 'llm', cpuS.file), gpu: false, gpuLayers: 0, contextSize: 4096, threads: 3, sequences: 2 },
    ]);
    // Séquence de l'agent ; fonctions déclarées sans gestionnaire (rien n'est exécuté).
    const call = fake.calls[0]!;
    expect(call.sequence).toBe(0);
    expect(call.history).toEqual([
      { type: 'system', text: 'Tu es Ifa.' },
      { type: 'user', text: 'ouvre la calculatrice' },
    ]);
    expect(Object.keys(call.options.functions!)).toEqual(['apps_open', 'system_volume']);
    for (const fn of Object.values(call.options.functions!)) expect(fn).not.toHaveProperty('handler');
    expect(call.options.maxTokens).toBe(256);
  });

  it('maps_history_with_tool_results', async () => {
    const fake = fakeBackend({ agent: [reply({ response: 'C’est ouvert.' })] });
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    const deltas: string[] = [];
    const result = await local.complete(
      request({
        messages: [
          { role: 'user', content: 'ouvre la calculatrice' },
          { role: 'assistant', content: '', toolCalls: [{ id: 'c1', name: 'apps_open', args: { name: 'Calculatrice' } }] },
          { role: 'tool', callId: 'c1', name: 'apps_open', content: '{"ok":true}' },
        ],
        onTextDelta: (d) => deltas.push(d),
      }),
    );
    expect(result).toMatchObject({ text: 'C’est ouvert.', toolCalls: [], finish: 'stop' });
    expect(fake.calls[0]!.history).toEqual([
      { type: 'system', text: 'Tu es Ifa.' },
      { type: 'user', text: 'ouvre la calculatrice' },
      {
        type: 'model',
        response: [{ type: 'functionCall', name: 'apps_open', params: { name: 'Calculatrice' }, result: '{"ok":true}' }],
      },
    ]);
    expect(typeof fake.calls[0]!.options.onTextChunk).toBe('function');
  });

  it('optional_params_become_nullable_and_nulls_are_dropped', async () => {
    expect(toGbnfSchema(VOLUME.parameters)).toEqual({
      type: 'object',
      properties: {
        action: { enum: ['get', 'set'] },
        level: { oneOf: [{ type: 'integer', description: 'Niveau' }, { type: 'null' }] },
      },
    });
    // Mots-clés inconnus de la grammaire retirés (motif, défaut, bornes numériques).
    expect(
      toGbnfSchema({
        type: 'object',
        properties: { day: { type: 'string', pattern: '^x$', default: 'today' } },
        required: ['day'],
      }),
    ).toEqual({ type: 'object', properties: { day: { type: 'string' } } });
    const fake = fakeBackend({
      agent: [
        reply({
          functionCalls: [{ functionName: 'system_volume', params: { action: 'get', level: null }, raw: [] }],
          metadata: { stopReason: 'functionCalls' },
        }),
      ],
    });
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    const result = await local.complete(request());
    expect(result.toolCalls[0]!.args).toEqual({ action: 'get' });
  });

  it('tool_call_written_as_text_is_recovered', async () => {
    const texts = [
      '{"name": "apps_open", "arguments": {"name": "Calculatrice"}}',
      '<tool_call>\n{"name": "apps_open", "arguments": {"name": "Calculatrice"}}\n</tool_call>',
      'apps_open\n{"name": "Calculatrice"}',
    ];
    const fake = fakeBackend({
      agent: [
        ...texts.map((response) => reply({ response })),
        // Outil inconnu, ou texte ordinaire : laissés en texte.
        reply({ response: '{"name": "rm_rf", "arguments": {}}' }),
        reply({ response: 'Il faut utiliser apps_open.' }),
      ],
    });
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    for (const text of texts) {
      const result = await local.complete(request());
      expect(result, text).toMatchObject({ text: '', finish: 'tool_calls', toolCalls: [{ name: 'apps_open', args: { name: 'Calculatrice' } }] });
    }
    for (const text of ['{"name": "rm_rf", "arguments": {}}', 'Il faut utiliser apps_open.']) {
      expect(await local.complete(request())).toMatchObject({ text, toolCalls: [], finish: 'stop' });
    }
  });

  it('missing_file_is_absent', async () => {
    const fake = fakeBackend();
    const local = new LocalLlama({
      modelsDir: modelsDirWith(),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    expect(local.state()).toBe('absent');
    const error = await local.complete(request()).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ModelError);
    expect((error as ModelError).code).toBe('provider');
    await expect(local.load()).rejects.toBeInstanceOf(ModelError);
    // Jamais de chargement ni de téléchargement.
    expect(fake.loads).toEqual([]);
  });

  it('local_model_rejects_images', async () => {
    const fake = fakeBackend({ agent: [reply({ response: 'never' })] });
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    const image = { type: 'image' as const, mime: 'image/jpeg' as const, data: 'AAAA' };
    const error = await local
      .complete(request({ messages: [{ role: 'user', content: [{ type: 'text', text: 'look' }, image] }] }))
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ModelError);
    expect((error as ModelError).code).toBe('provider');
    expect((error as ModelError).message).toBe('le modèle local ne voit pas les images');
    expect(fake.calls).toEqual([]);
  });

  it('disabled_never_loads', async () => {
    const fake = fakeBackend();
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      enabled: false,
      backend: fake.backend,
    });
    expect(local.state()).toBe('disabled');
    expect(((await local.complete(request()).catch((e: unknown) => e)) as ModelError).code).toBe('provider');
    expect(fake.loads).toEqual([]);
  });

  it('state_follows_load_and_unload', async () => {
    const fake = fakeBackend();
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    expect(local.state()).toBe('ready');
    const loading = local.load();
    expect(local.state()).toBe('loading');
    await loading;
    expect(local.state()).toBe('ready');
    await local.load();
    expect(fake.loads).toHaveLength(1);
    await local.unload();
    expect(fake.disposed()).toBe(1);
  });

  it('ultralight_unloads_after_idle', async () => {
    vi.useFakeTimers();
    const fake = fakeBackend({ agent: [reply({ response: 'a' }), reply({ response: 'b' })] });
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'on_demand',
      backend: fake.backend,
    });
    // Rien n'est chargé avant la première demande.
    expect(fake.loads).toHaveLength(0);
    await local.complete(request());
    expect(fake.loads).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(119_000);
    expect(fake.disposed()).toBe(0);
    // Une nouvelle demande repousse le déchargement.
    await local.complete(request());
    await vi.advanceTimersByTimeAsync(119_000);
    expect(fake.disposed()).toBe(0);
    await vi.advanceTimersByTimeAsync(1_000);
    expect(fake.disposed()).toBe(1);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('resident_model_stays_loaded', async () => {
    vi.useFakeTimers();
    const fake = fakeBackend({ agent: [reply({ response: 'a' })] });
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    await local.complete(request());
    // Aucune minuterie ni boucle active au repos.
    expect(vi.getTimerCount()).toBe(0);
    await vi.advanceTimersByTimeAsync(3_600_000);
    expect(fake.disposed()).toBe(0);
  });

  it('cancellation_rethrows_signal_reason', async () => {
    const fake = fakeBackend({ agent: [reply()], delayMs: 1_000 });
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    const controller = new AbortController();
    const pending = local.complete(request({ signal: controller.signal }));
    setTimeout(() => controller.abort(new Error('annulé')), 10);
    await expect(pending).rejects.toThrow('annulé');
  });

  it('metal_tier_uses_metal_and_two_threads', async () => {
    const metalModel = localModelFor('metal-m');
    const fake = fakeBackend();
    const local = new LocalLlama({
      modelsDir: modelsDirWith(metalModel.file),
      model: metalModel,
      tier: 'metal-m',
      hardware: { ...hw, arch: 'aarch64', appleSilicon: true, gpu: 'metal', physicalCores: 10 },
      residency: 'resident',
      backend: fake.backend,
    });
    await local.load();
    expect(fake.loads[0]).toMatchObject({ gpu: 'metal', gpuLayers: 'auto', contextSize: 8192, threads: 2 });
  });

  it('cpu_tier_on_apple_silicon_uses_metal_binary_without_offload', async () => {
    // Le seul binaire arm64 est celui de Metal : on le charge, mais sans couche sur le GPU.
    const model = localModelFor('cpu-m');
    const fake = fakeBackend();
    const local = new LocalLlama({
      modelsDir: modelsDirWith(model.file),
      model,
      tier: 'cpu-m',
      hardware: { ...hw, arch: 'aarch64', appleSilicon: true, gpu: 'metal', physicalCores: 10 },
      residency: 'resident',
      backend: fake.backend,
    });
    await local.load();
    expect(fake.loads[0]).toMatchObject({ gpu: 'metal', gpuLayers: 0, contextSize: 4096, threads: 6 });
  });
});

describe('classify', () => {
  const make = (classifier: Response[], delayMs?: number, loadMs?: number) => {
    const fake = fakeBackend({ classifier, delayMs, loadMs });
    const local = new LocalLlama({
      modelsDir: modelsDirWith(cpuS.file),
      model: cpuS,
      tier: 'cpu-s',
      hardware: hw,
      residency: 'resident',
      backend: fake.backend,
    });
    return { fake, local };
  };

  it('routes_with_json_grammar_on_classifier_sequence', async () => {
    const { fake, local } = make([reply({ response: '{"route":"simple"}' }), reply({ response: '{"route":"general"}' })]);
    expect(await classify('ouvre Safari', local)).toBe('simple');
    expect(await classify('raconte-moi une blague', local)).toBe('general');
    // Grammaire compacte compilée une fois : la route tient dans les 8 jetons.
    expect(fake.grammars).toEqual([ROUTE_GBNF]);
    expect(ROUTE_GBNF).toBe('root ::= "{\\"route\\":\\"" ( "simple" | "general" | "complex" ) "\\"}"');
    for (const call of fake.calls) {
      expect(call.sequence).toBe(1);
      expect(call.options.maxTokens).toBe(CLASSIFY_MAX_TOKENS);
      expect(call.options.grammar).toBeDefined();
      expect(call.options.functions).toBeUndefined();
    }
    expect(CLASSIFY_MAX_TOKENS).toBe(8);
    // Le texte de l'utilisateur est le dernier message, après la consigne fixe.
    expect(fake.calls[0]!.history.at(-1)).toEqual({ type: 'user', text: 'ouvre Safari' });
  });

  it('classifier_times_out', async () => {
    expect(CLASSIFY_TIMEOUT_MS).toBe(3_000);
    const { local } = make([reply({ response: '{"route":"simple"}' })], 5_000);
    const started = Date.now();
    const error = await classify('ouvre Safari', local, { timeoutMs: 50 }).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ModelError);
    expect(Date.now() - started).toBeLessThan(1_000);
  });

  it('truncated_route_resolves_by_unique_prefix', async () => {
    // 8 jetons peuvent couper « complex » : la grammaire garantit un préfixe d'une route.
    const { local } = make([reply({ response: '{"route":"compl' }), reply({ response: '{"route":"' })]);
    expect(await classify('Rédige un plan détaillé', local)).toBe('complex');
    await expect(classify('x', local)).rejects.toBeInstanceOf(ModelError);
  });

  it('timeout_starts_once_the_model_is_loaded', async () => {
    const { local } = make([reply({ response: '{"route":"simple"}' })], undefined, 300);
    expect(await classify('ouvre Safari', local, { timeoutMs: 100 })).toBe('simple');
  });

  it('caller_abort_honored_during_model_load', async () => {
    const { local } = make([reply({ response: '{"route":"simple"}' })], undefined, 400);
    const controller = new AbortController();
    const started = Date.now();
    setTimeout(() => controller.abort(new Error('annulé')), 30);
    await expect(classify('ouvre Safari', local, { signal: controller.signal })).rejects.toThrow('annulé');
    expect(Date.now() - started).toBeLessThan(300);
    // Déjà annulé : rien n'est lancé.
    await expect(classify('x', local, { signal: AbortSignal.abort(new Error('déjà')) })).rejects.toThrow('déjà');
  });

  it('invalid_route_is_an_error', async () => {
    const { local } = make([reply({ response: '{"route":"autre"}' })]);
    await expect(classify('x', local)).rejects.toBeInstanceOf(ModelError);
  });
});

describe.skipIf(!process.env.IFA_LLM_DIR)('real_model_smoke', () => {
  it(
    'opens_calculator',
    async () => {
      const local = new LocalLlama({
        modelsDir: process.env.IFA_LLM_DIR!,
        llmDir: process.env.IFA_LLM_DIR!,
        model: cpuS,
        tier: 'cpu-s',
        hardware: hw,
        residency: 'resident',
      });
      try {
        const result = await local.complete(
          request({ system: 'Tu es Ifa, un assistant sur Mac. Utilise les outils.', messages: [{ role: 'user', content: 'ouvre l’application Calculatrice' }] }),
        );
        expect(result.toolCalls[0]).toMatchObject({ name: 'apps_open', args: { name: 'Calculatrice' } });
      } finally {
        await local.unload();
      }
    },
    120_000,
  );
});

describe('modèles locaux dans les rôles', () => {
  const settings = (roles: unknown) => ({ get: (k: string) => (k === 'models.roles' ? roles : null) });
  const id = localModelFor('cpu-m').id;

  it('local_model_assignable_to_any_text_role', async () => {
    const { readRolesConfig, resolveRole, providersNeeded } = await import('../src/models/roles.js');
    const { modelClientFor, customModelSchema } = await import('../src/models/custom.js');
    const roles = readRolesConfig(
      settings({
        general: { provider: 'local', model: id },
        complex: { provider: 'local', model: id, baseUrl: 'https://x.test' },
        vision: { provider: 'local', model: id },
      }),
    );
    expect(roles.general).toEqual({ provider: 'local', model: id });
    // URL refusée pour un modèle local.
    expect(roles.complex).toBeNull();
    expect(readRolesConfig(settings({ general: { provider: 'local', model: '../x' } })).general).toBeNull();
    const general = resolveRole('general', roles);
    expect(general).toMatchObject({ role: 'general', info: { provider: 'local', model: id, source: 'local', tools: true, vision: false } });
    expect(general.info).toMatchObject({ priceInPerM: 0, priceOutPerM: 0 });
    // Pas de capacité image déclarée : jamais pour `vision`.
    expect(resolveRole('vision', roles).choice).toBeNull();
    expect(providersNeeded(roles)).toEqual([]);
    // Client local fourni par l'appelant ; aucune clé demandée.
    const keys = {
      entry: vi.fn(async () => ({ value: null, origin: null })),
      getCustom: vi.fn(async () => ({ value: null, origin: null })),
    };
    const fake = { kind: 'local', provider: 'local', modelId: id, online: false, complete: vi.fn() } as const;
    const client = await modelClientFor(general.info!, keys, settings(null), { local: (m) => (m === id ? fake : null) });
    expect(client).toBe(fake);
    expect(keys.entry).not.toHaveBeenCalled();
    const missing = await modelClientFor(general.info!, keys, settings(null)).catch((e: unknown) => e);
    expect((missing as ModelError).code).toBe('provider');
    // Un modèle personnalisé ne peut pas se déclarer local.
    expect(customModelSchema.safeParse({ provider: 'local', model: id, tools: true, vision: false }).success).toBe(false);
  });
});
