import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import type { HardwareInfo } from '@ifa/protocol';
import { LocalLlama } from '../src/models/local/llama.js';
import { classify } from '../src/models/local/classifier.js';
import { workerBackend } from '../src/models/local/worker-client.js';
import { ModelError, type CompleteRequest } from '../src/models/types.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();
const FAKE = fileURLToPath(new URL('./fixtures/fake-llm-worker.mjs', import.meta.url));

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

function setup(file = 'm.gguf', opts: Parameters<typeof workerBackend>[0] = {}) {
  const dir = tmp();
  mkdirSync(join(dir, 'llm'));
  writeFileSync(join(dir, 'llm', file), 'gguf');
  const journal = join(dir, 'journal.ndjson');
  const local = new LocalLlama({
    modelsDir: dir,
    model: { id: 'm', file },
    tier: 'cpu-s',
    hardware: hw,
    residency: 'resident',
    backend: workerBackend({ args: [FAKE, journal], ...opts }),
  });
  const events = () =>
    existsSync(journal)
      ? readFileSync(journal, 'utf8')
          .split('\n')
          .filter(Boolean)
          .map((l) => JSON.parse(l) as { event: string; env?: string[]; request?: Record<string, unknown> })
      : [];
  return { local, events };
}

const request = (text: string, over: Partial<CompleteRequest> = {}): CompleteRequest => ({
  system: 'Tu es Ifa.',
  messages: [{ role: 'user', content: text }],
  tools: [{ name: 'apps_open', description: 'Ouvre', parameters: { type: 'object', properties: { name: { type: 'string' } }, required: ['name'] } }],
  signal: new AbortController().signal,
  maxOutputTokens: 64,
  ...over,
});

async function waitFor(cond: () => boolean): Promise<void> {
  for (let i = 0; i < 400 && !cond(); i++) await new Promise((r) => setTimeout(r, 5));
  expect(cond()).toBe(true);
}

describe('processus du modèle local', () => {
  it('runs_with_empty_env_and_returns_calls_without_executing', async () => {
    const { local, events } = setup();
    const deltas: string[] = [];
    try {
      const result = await local.complete(request('Calculatrice', { onTextDelta: (d) => deltas.push(d) }));
      expect(result).toMatchObject({ toolCalls: [{ name: 'apps_open', args: { name: 'Calculatrice' } }], finish: 'tool_calls' });
      expect(result.usage).toEqual({ inputTokens: 10, outputTokens: 5 });
      expect(deltas.join('')).toBe('prêt');
      const start = events().find((e) => e.event === 'start')!;
      // Aucun secret, aucune variable : environnement vide (macOS ajoute de lui-même l'encodage
      // de texte de CoreFoundation au lancement de tout processus).
      expect(start.env!.filter((k) => k !== '__CF_USER_TEXT_ENCODING')).toEqual([]);
      const load = events().find((e) => e.event === 'load')!;
      expect(load.request!.options).toMatchObject({ gpu: false, gpuLayers: 0, contextSize: 4096, sequences: 2 });
      // Seule la conversation passe au processus.
      const generate = events().find((e) => e.event === 'generate')!;
      expect(Object.keys(generate.request!).sort()).toEqual(['history', 'id', 'op', 'options', 'sequence']);
    } finally {
      await local.unload();
    }
    expect(events().some((e) => e.event === 'dispose')).toBe(true);
  });

  it('classifier_grammar_goes_to_the_worker_as_text', async () => {
    const { local, events } = setup();
    try {
      await classify('x', local).catch(() => {});
      const generate = events().find((e) => e.event === 'generate')!;
      expect(generate.request).toMatchObject({ sequence: 1, options: { maxTokens: 8 } });
      expect((generate.request!.options as { grammar: string }).grammar).toMatch(/^root ::= /);
    } finally {
      await local.unload();
    }
  });

  it('cancel_reaches_the_worker', async () => {
    const { local, events } = setup();
    try {
      await local.load();
      const controller = new AbortController();
      const pending = local.complete(request('slow', { signal: controller.signal }));
      await waitFor(() => events().some((e) => e.event === 'generate'));
      controller.abort(new Error('annulé'));
      await expect(pending).rejects.toThrow('annulé');
      await waitFor(() => events().some((e) => e.event === 'cancel'));
      // Le processus reste utilisable.
      expect((await local.complete(request('Notes'))).toolCalls[0]!.args).toEqual({ name: 'Notes' });
    } finally {
      await local.unload();
    }
  });

  it('crash_restarts_once_then_unavailable', async () => {
    const { local, events } = setup();
    const starts = () => events().filter((e) => e.event === 'start').length;
    try {
      const first = await local.complete(request('crash')).catch((e: unknown) => e);
      expect(first).toBeInstanceOf(ModelError);
      expect(local.state()).toBe('ready');
      // Relancé une fois.
      expect((await local.complete(request('Notes'))).toolCalls).toHaveLength(1);
      expect(starts()).toBe(2);
      expect(await local.complete(request('crash')).catch((e: unknown) => e)).toBeInstanceOf(ModelError);
      expect(local.state()).toBe('unavailable');
      // Plus relancé.
      expect(((await local.complete(request('Notes')).catch((e: unknown) => e)) as ModelError).code).toBe('provider');
      expect(starts()).toBe(2);
    } finally {
      await local.unload();
    }
  });

  it('hung_worker_is_killed_on_timeout', async () => {
    const hungLoad = setup('hang-load.gguf', { loadTimeoutMs: 100 });
    expect(await hungLoad.local.load().catch((e: unknown) => e)).toBeInstanceOf(ModelError);
    const hungGenerate = setup('m.gguf', { generateTimeoutMs: 100 });
    expect(await hungGenerate.local.complete(request('hang')).catch((e: unknown) => e)).toBeInstanceOf(ModelError);
    await hungGenerate.local.unload();
  });

  it('brain_never_loads_node_llama_cpp_itself', () => {
    const src = fileURLToPath(new URL('../src', import.meta.url));
    const files = (dir: string): string[] =>
      readdirSync(dir).flatMap((name) => {
        const path = join(dir, name);
        return statSync(path).isDirectory() ? files(path) : [path];
      });
    const worker = join(src, 'models', 'local', 'worker.ts');
    for (const file of files(src)) {
      if (file === worker) continue;
      const text = readFileSync(file, 'utf8');
      // Seuls des types peuvent venir de node-llama-cpp hors du processus du modèle.
      expect(/import\(\s*['"]node-llama-cpp['"]\s*\)/.test(text), file).toBe(false);
      for (const m of text.matchAll(/^import\s+(type\s+)?[^;]*from\s+['"]node-llama-cpp['"]/gm)) expect(m[1], file).toBe('type ');
    }
  });

  it('hostile_worker_output_kills_the_worker_and_counts_as_crash', async () => {
    const alive = (pid: number) => {
      try {
        process.kill(pid, 0);
        return true;
      } catch {
        return false;
      }
    };
    for (const bad of ['bad-null', 'bad-noid', 'bad-errnull', 'bad-text', 'bad-result', 'bad-big', 'bad-endless', 'bad-stream']) {
      const { local, events } = setup();
      try {
        const error = await local.complete(request(bad, { onTextDelta: () => {} })).catch((e: unknown) => e);
        expect(error, bad).toBeInstanceOf(ModelError);
        const pid = (events().find((e) => e.event === 'start') as unknown as { pid: number }).pid;
        await waitFor(() => !alive(pid));
        // Compté comme un arrêt : relancé une fois, puis indisponible.
        expect(local.state(), bad).toBe('ready');
        await local.complete(request(bad, { onTextDelta: () => {} })).catch(() => {});
        expect(local.state(), bad).toBe('unavailable');
      } finally {
        await local.unload();
      }
    }
  }, 30_000);

  it('worker_killed_after_cancel_grace_restarts_without_counting', async () => {
    const { local, events } = setup('m.gguf', { cancelGraceMs: 50 });
    const starts = () => events().filter((e) => e.event === 'start').length;
    try {
      for (let round = 1; round <= 3; round++) {
        const controller = new AbortController();
        const pending = local.complete(request('stuck', { signal: controller.signal }));
        await waitFor(() => events().filter((e) => e.event === 'generate').length >= round * 2 - 1);
        controller.abort(new Error('annulé'));
        await expect(pending).rejects.toThrow('annulé');
        await new Promise((r) => setTimeout(r, 150));
        // Relancé sans erreur ni décompte.
        expect((await local.complete(request('Notes'))).toolCalls).toHaveLength(1);
        expect(local.state()).toBe('ready');
        expect(starts()).toBe(round + 1);
      }
    } finally {
      await local.unload();
    }
  });

  it('idle_worker_death_counts_as_crash', async () => {
    const { local, events } = setup();
    const starts = () => events().filter((e) => e.event === 'start').length;
    const exited = (n: number) => events().filter((e) => e.event === 'generate').length >= n;
    try {
      // Réponse rendue, puis le processus meurt au repos : compté à la demande suivante.
      expect((await local.complete(request('exit-after'))).toolCalls).toHaveLength(1);
      await waitFor(() => exited(1));
      await new Promise((r) => setTimeout(r, 100));
      expect((await local.complete(request('exit-after'))).toolCalls).toHaveLength(1);
      expect(starts()).toBe(2);
      await new Promise((r) => setTimeout(r, 100));
      expect(await local.complete(request('Notes')).catch((e: unknown) => e)).toBeInstanceOf(ModelError);
      expect(local.state()).toBe('unavailable');
      expect(starts()).toBe(2);
    } finally {
      await local.unload();
    }
  });
});
