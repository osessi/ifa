import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { redirectConsoleToStderr } from '../src/stdio-guard.js';
import { clearKnownSecrets, registerSecret } from '../src/log/redact.js';

const KEY = 'zq9-not-a-recognizable-key';
const BEARER = 'Authorization: Bearer sk-abcdefghijklmnop1234';

/** Chaque méthode de la console qui imprime, appelée avec un secret. */
const PRINTING_CALLS: Record<string, () => void> = {
  log: () => console.log(`log key=${KEY}`, { headers: BEARER }),
  info: () => console.info(`info key=${KEY}`, { headers: BEARER }),
  debug: () => console.debug(`debug key=${KEY}`, { headers: BEARER }),
  warn: () => console.warn(`warn key=${KEY}`, { headers: BEARER }),
  error: () => console.error(`error key=${KEY}`, { headers: BEARER }),
  trace: () => console.trace(`trace key=${KEY}`, { headers: BEARER }),
  dir: () => console.dir({ dir: `key=${KEY}`, headers: BEARER }, { depth: 3 }),
  dirxml: () => console.dirxml(`dirxml key=${KEY}`, { headers: BEARER }),
  table: () => console.table([{ table: `key=${KEY}`, headers: BEARER }]),
  group: () => console.group(`group key=${KEY}`),
  groupCollapsed: () => console.groupCollapsed(`groupCollapsed key=${KEY}`),
  count: () => console.count(`count key=${KEY}`),
  timeLog: () => {
    console.time(`time key=${KEY}`);
    console.timeLog(`time key=${KEY}`, BEARER);
  },
  timeEnd: () => {
    console.time(`end key=${KEY}`);
    console.timeEnd(`end key=${KEY}`);
  },
  assert: () => console.assert(false, `assert key=${KEY}`, BEARER),
};

describe('redirectConsoleToStderr', () => {
  const original = { ...console };
  for (const name of Object.keys(console) as (keyof Console)[]) {
    (original as Record<string, unknown>)[name] = console[name];
  }
  afterEach(() => {
    Object.assign(console, original);
    clearKnownSecrets();
    vi.restoreAllMocks();
  });

  it('sends console.log/info/debug to stderr and nothing to stdout', () => {
    const out = vi.spyOn(process.stdout, 'write').mockReturnValue(true);
    const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    redirectConsoleToStderr();
    console.log('a', 1);
    console.info('b');
    console.debug({ c: 2 });
    expect(out).not.toHaveBeenCalled();
    expect(err.mock.calls.map((c) => c[0])).toEqual(['a 1\n', 'b\n', '{ c: 2 }\n']);
  });

  for (const [name, call] of Object.entries(PRINTING_CALLS)) {
    it(`console.${name} goes to stderr, masked, never to stdout`, () => {
      registerSecret(KEY);
      const out = vi.spyOn(process.stdout, 'write').mockReturnValue(true);
      const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
      redirectConsoleToStderr();
      call();
      console.groupEnd();
      expect(out).not.toHaveBeenCalled();
      const printed = err.mock.calls.map((c) => String(c[0])).join('');
      expect(printed).toContain('[secret]');
      expect(printed).not.toContain(KEY);
      expect(printed).not.toContain('sk-abcdefghijklmnop1234');
    });
  }

  it('masks an Error passed to console.error', () => {
    registerSecret(KEY);
    const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    redirectConsoleToStderr();
    console.error(new Error(`401 bad key ${KEY}`));
    const printed = err.mock.calls.map((c) => String(c[0])).join('');
    expect(printed).toContain('401 bad key [secret]');
    expect(printed).not.toContain(KEY);
  });
});

describe('garde de la console, avant tout import', () => {
  const original = { ...console };
  const originalLogger = (globalThis as { AI_SDK_LOG_WARNINGS?: unknown }).AI_SDK_LOG_WARNINGS;
  afterEach(() => {
    Object.assign(console, original);
    (globalThis as { AI_SDK_LOG_WARNINGS?: unknown }).AI_SDK_LOG_WARNINGS = originalLogger;
    clearKnownSecrets();
    vi.restoreAllMocks();
  });

  it('main imports the guard entry module first', () => {
    const main = readFileSync(fileURLToPath(new URL('../src/main.ts', import.meta.url)), 'utf8');
    const firstImport = main.split('\n').find((line) => line.startsWith('import '));
    expect(firstImport).toBe("import './console-guard.js';");
  });

  it('masks a provider SDK console.warn once the guard module is loaded', async () => {
    const out = vi.spyOn(process.stdout, 'write').mockReturnValue(true);
    const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    vi.resetModules();
    await import('../src/console-guard.js');
    // Modules rechargés : le secret s'enregistre dans l'instance que la garde utilise.
    (await import('../src/log/redact.js')).registerSecret(KEY);
    // Sans `process.emitWarning`, le SDK écrit ses avertissements par console.warn.
    (globalThis as { AI_SDK_LOG_WARNINGS?: unknown }).AI_SDK_LOG_WARNINGS = undefined;
    const savedEmitWarning = process.emitWarning;
    (process as { emitWarning?: unknown }).emitWarning = undefined;
    try {
      const { streamText, simulateReadableStream } = await import('ai');
      const { MockLanguageModelV4 } = await import('ai/test');
      const model = new MockLanguageModelV4({
        doStream: async () => ({
          stream: simulateReadableStream({
            chunks: [
              { type: 'stream-start' as const, warnings: [{ type: 'other' as const, message: `key=${KEY}` }] },
              {
                type: 'finish' as const,
                usage: {
                  inputTokens: { total: 1, noCache: 1, cacheRead: 0, cacheWrite: 0 },
                  outputTokens: { total: 1, text: 1, reasoning: 0 },
                },
                finishReason: { unified: 'stop' as const, raw: undefined },
              },
            ],
          }),
        }),
      });
      const consoleWarn = vi.spyOn(console, 'warn');
      await streamText({ model, prompt: 'x' }).consumeStream();
      expect(consoleWarn).toHaveBeenCalled();
    } finally {
      process.emitWarning = savedEmitWarning;
    }
    expect(out).not.toHaveBeenCalled();
    const printed = err.mock.calls.map((c) => String(c[0])).join('');
    expect(printed).toContain('key=[secret]');
    expect(printed).not.toContain(KEY);
  });

  it('routes SDK warnings through the masked log', async () => {
    const out = vi.spyOn(process.stdout, 'write').mockReturnValue(true);
    const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    const warned = vi.spyOn(process, 'emitWarning');
    vi.resetModules();
    await import('../src/console-guard.js');
    // Modules rechargés : le secret s'enregistre dans l'instance que la garde utilise.
    (await import('../src/log/redact.js')).registerSecret(KEY);
    const logger = (globalThis as { AI_SDK_LOG_WARNINGS?: unknown }).AI_SDK_LOG_WARNINGS;
    expect(typeof logger).toBe('function');
    (logger as (o: unknown) => void)({ warnings: [{ type: 'other', message: `key=${KEY}` }], provider: 'p', model: 'm' });
    expect(warned).not.toHaveBeenCalled();
    expect(out).not.toHaveBeenCalled();
    const printed = err.mock.calls.map((c) => String(c[0])).join('');
    expect(printed).toContain('key=[secret]');
    expect(printed).not.toContain(KEY);
  });
});

describe('variables d’environnement des fournisseurs', () => {
  it('scrubs provider keys and base URLs, keeps the rest', async () => {
    const { scrubProviderEnv } = await import('../src/stdio-guard.js');
    const env: NodeJS.ProcessEnv = {
      ANTHROPIC_API_KEY: 'k',
      ANTHROPIC_BASE_URL: 'u',
      OPENAI_BASE_URL: 'u',
      OPENAI_ORGANIZATION: 'o',
      DEEPSEEK_API_KEY: 'k',
      GOOGLE_GENERATIVE_AI_API_KEY: 'k',
      MISTRAL_API_KEY: 'k',
      OPENROUTER_API_KEY: 'k',
      DASHSCOPE_API_KEY: 'k',
      AI_GATEWAY_API_KEY: 'k',
      OLLAMA_HOST: 'h',
      HOME: '/home/test',
      PATH: '/usr/bin',
    };
    scrubProviderEnv(env);
    expect(env).toEqual({ HOME: '/home/test', PATH: '/usr/bin' });
  });
});

