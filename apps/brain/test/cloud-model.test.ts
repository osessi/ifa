import { createServer, type IncomingHttpHeaders, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { APICallError, simulateReadableStream } from 'ai';
import { MockLanguageModelV4 } from 'ai/test';
import type { LanguageModelV4CallOptions, LanguageModelV4StreamPart } from '@ai-sdk/provider';
import { createCloudModel } from '../src/models/cloud.js';
import { baseUrlFor, isAllowedBaseUrl } from '../src/models/providers.js';
import { MAX_IMAGE_BYTES, ModelError, type CompleteRequest, type ToolDef } from '../src/models/types.js';
import { visionReady } from '../src/agent/router.js';
import { applyPreset } from '../src/models/roles.js';
import { clearKnownSecrets } from '../src/log/redact.js';

const USAGE = {
  inputTokens: { total: 12, noCache: 12, cacheRead: 0, cacheWrite: 0 },
  outputTokens: { total: 7, text: 7, reasoning: 0 },
};

const FILES_OPEN: ToolDef = {
  name: 'files_open',
  description: 'Ouvre un fichier',
  parameters: { type: 'object', properties: { path: { type: 'string' } }, required: ['path'] },
};

/** Modèle simulé qui rend `chunks` et garde les options de chaque appel. */
function streaming(chunks: LanguageModelV4StreamPart[]) {
  const calls: LanguageModelV4CallOptions[] = [];
  const model = new MockLanguageModelV4({
    doStream: async (options) => {
      calls.push(options);
      return { stream: simulateReadableStream({ chunks, initialDelayInMs: null, chunkDelayInMs: null }) };
    },
  });
  return { model, calls };
}

function failing(error: unknown) {
  return new MockLanguageModelV4({
    doStream: async () => {
      throw error;
    },
  });
}

const request = (over: Partial<CompleteRequest> = {}): CompleteRequest => ({
  system: 'Tu es Ifa.',
  messages: [{ role: 'user', content: 'ouvre /tmp/x' }],
  tools: [FILES_OPEN],
  signal: new AbortController().signal,
  maxOutputTokens: 256,
  ...over,
});

const cloud = (model: MockLanguageModelV4, apiKey: string | null = 'test-key-0000000000') =>
  createCloudModel({ provider: 'anthropic', modelId: 'mock-model', apiKey }, { model });

afterEach(() => {
  clearKnownSecrets();
  vi.restoreAllMocks();
});

describe('createCloudModel', () => {
  it('maps_tool_calls_without_executing', async () => {
    const { model, calls } = streaming([
      { type: 'stream-start', warnings: [] },
      { type: 'tool-call', toolCallId: 'c1', toolName: 'files_open', input: '{"path":"/tmp/x"}' },
      { type: 'finish', usage: USAGE, finishReason: { unified: 'tool-calls', raw: 'tool_use' } },
    ]);
    const result = await cloud(model).complete(request());
    expect(result.toolCalls).toEqual([{ id: 'c1', name: 'files_open', args: { path: '/tmp/x' } }]);
    expect(result.finish).toBe('tool_calls');
    expect(result.usage).toEqual({ inputTokens: 12, outputTokens: 7 });
    // Un seul appel au modèle : aucun outil exécuté, la boucle reste maison.
    expect(calls).toHaveLength(1);
    expect(calls[0]!.toolChoice).toEqual({ type: 'auto' });
    expect(calls[0]!.tools).toEqual([
      { type: 'function', name: 'files_open', description: 'Ouvre un fichier', inputSchema: FILES_OPEN.parameters },
    ]);
    expect(calls[0]!.maxOutputTokens).toBe(256);
  });

  it('streams_text_deltas', async () => {
    const { model } = streaming([
      { type: 'stream-start', warnings: [] },
      { type: 'text-start', id: 't' },
      { type: 'text-delta', id: 't', delta: 'Bon' },
      { type: 'text-delta', id: 't', delta: 'jour' },
      { type: 'text-delta', id: 't', delta: ' !' },
      { type: 'text-end', id: 't' },
      { type: 'finish', usage: USAGE, finishReason: { unified: 'stop', raw: 'end_turn' } },
    ]);
    const deltas: string[] = [];
    const result = await cloud(model).complete(request({ onTextDelta: (d) => deltas.push(d) }));
    expect(deltas).toEqual(['Bon', 'jour', ' !']);
    expect(result.text).toBe('Bonjour !');
    expect(result.toolCalls).toEqual([]);
    expect(result.finish).toBe('stop');
  });

  it('maps_finish_reasons', async () => {
    const finish = async (unified: 'length' | 'content-filter' | 'other') => {
      const { model } = streaming([
        { type: 'finish', usage: USAGE, finishReason: { unified, raw: undefined } },
      ]);
      return (await cloud(model).complete(request())).finish;
    };
    expect(await finish('length')).toBe('length');
    expect(await finish('content-filter')).toBe('refusal');
    expect(await finish('other')).toBe('stop');
  });

  it('converts_history_with_stable_prefix', async () => {
    const { model, calls } = streaming([
      { type: 'finish', usage: USAGE, finishReason: { unified: 'stop', raw: undefined } },
    ]);
    const client = cloud(model);
    const messages: CompleteRequest['messages'] = [
      { role: 'user', content: 'ouvre /tmp/x' },
      { role: 'assistant', content: 'Je l’ouvre.', toolCalls: [{ id: 'c1', name: 'files_open', args: { path: '/tmp/x' } }] },
      { role: 'tool', callId: 'c1', name: 'files_open', content: '{"opened":true}' },
    ];
    await client.complete(request({ messages }));
    await client.complete(request({ messages: [...messages, { role: 'user', content: 'merci' }] }));
    expect(calls[0]!.prompt).toEqual([
      { role: 'system', content: 'Tu es Ifa.' },
      { role: 'user', content: [{ type: 'text', text: 'ouvre /tmp/x' }] },
      {
        role: 'assistant',
        content: [
          { type: 'text', text: 'Je l’ouvre.' },
          { type: 'tool-call', toolCallId: 'c1', toolName: 'files_open', input: { path: '/tmp/x' } },
        ],
      },
      {
        role: 'tool',
        content: [
          { type: 'tool-result', toolCallId: 'c1', toolName: 'files_open', output: { type: 'text', value: '{"opened":true}' } },
        ],
      },
    ]);
    // Préfixe identique d'un appel à l'autre (cache des fournisseurs).
    expect(calls[1]!.prompt.slice(0, 4)).toEqual(calls[0]!.prompt);
    expect(calls[1]!.tools).toEqual(calls[0]!.tools);
  });

  it('auth_error_is_bad_key_and_redacted', async () => {
    // Clé sans motif reconnaissable : seul l'enregistrement par createCloudModel la masque.
    const key = 'zq9-test-key-without-pattern';
    const stderr = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});
    const model = failing(
      new APICallError({
        message: `Invalid x-api-key: ${key}`,
        url: 'https://api.example.test/v1/messages',
        requestBodyValues: {},
        statusCode: 401,
        responseBody: `{"error":"bad key ${key}"}`,
      }),
    );
    const error = await cloud(model, key).complete(request()).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ModelError);
    expect((error as ModelError).code).toBe('bad_key');
    for (const text of [(error as Error).message, String((error as Error).stack), JSON.stringify(error)]) {
      expect(text).not.toContain(key);
    }
    expect((error as Error).message).toContain('[secret]');
    // Le SDK n'imprime pas l'erreur lui-même.
    expect(consoleError).not.toHaveBeenCalled();
    expect(stderr.mock.calls.map((c) => String(c[0])).join('')).not.toContain(key);
  });

  it('maps_rate_limit_offline_and_missing_key', async () => {
    const code = async (model: MockLanguageModelV4, apiKey: string | null = 'test-key-0000000000') =>
      ((await cloud(model, apiKey).complete(request()).catch((e: unknown) => e)) as ModelError).code;
    const apiError = (statusCode: number) =>
      new APICallError({ message: 'x', url: 'https://api.example.test', requestBodyValues: {}, statusCode, isRetryable: false });
    expect(await code(failing(apiError(429)))).toBe('rate_limited');
    expect(await code(failing(apiError(403)))).toBe('bad_key');
    expect(await code(failing(apiError(500)))).toBe('provider');
    const refused = Object.assign(new TypeError('fetch failed'), { cause: { code: 'ECONNREFUSED' } });
    expect(await code(failing(refused))).toBe('offline');
    const { model } = streaming([]);
    expect(await code(model, null)).toBe('bad_key');
  });

  it('rethrows_cancellation', async () => {
    const controller = new AbortController();
    const model = new MockLanguageModelV4({
      doStream: async ({ abortSignal }) => {
        controller.abort();
        abortSignal?.throwIfAborted();
        throw new Error('unreachable');
      },
    });
    const error = await cloud(model).complete(request({ signal: controller.signal })).catch((e: unknown) => e);
    expect(error).not.toBeInstanceOf(ModelError);
    expect((error as Error).name).toBe('AbortError');
  });

  it('ollama_loopback_is_offline', () => {
    const ollama = (baseUrl: string) =>
      createCloudModel({ provider: 'ollama', modelId: 'qwen3:4b', apiKey: null, baseUrl });
    expect(ollama('http://127.0.0.1:11434/v1').online).toBe(false);
    expect(ollama('http://localhost:11434/v1').online).toBe(false);
    expect(ollama('http://[::1]:11434/v1').online).toBe(false);
    expect(ollama('http://192.168.1.5:11434/v1').online).toBe(true);
    expect(ollama('http://127.0.0.1.example.com:11434/v1').online).toBe(true);
    // Sans réglage : `models.ollama.base_url` par défaut, sur la boucle locale.
    expect(createCloudModel({ provider: 'ollama', modelId: 'qwen3:4b', apiKey: null }).online).toBe(false);
    expect(createCloudModel({ provider: 'deepseek', modelId: 'm', apiKey: 'k' }).online).toBe(true);
  });

  it('dashscope_uses_openai_compatible', async () => {
    const key = 'sk-dashscope-test-0000000000';
    const seen: { url: string; headers: Headers; body: Record<string, unknown> }[] = [];
    const sse = [
      { id: '1', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { role: 'assistant', content: 'ok' }, finish_reason: null }] },
      { id: '1', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 3, completion_tokens: 1, total_tokens: 4 } },
    ]
      .map((c) => `data: ${JSON.stringify(c)}\n\n`)
      .join('')
      .concat('data: [DONE]\n\n');
    const fetch = vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
      seen.push({ url: String(input), headers: new Headers(init?.headers), body: JSON.parse(String(init?.body)) });
      return new Response(sse, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }) as unknown as typeof globalThis.fetch;

    const custom = createCloudModel(
      {
        provider: 'dashscope',
        modelId: 'qwen-test',
        apiKey: key,
        keyOrigin: 'https://ws1.ap-southeast-1.maas.aliyuncs.com',
      },
      { fetch },
    );
    const result = await custom.complete(request({ tools: [] }));
    expect(result.text).toBe('ok');
    expect(result.usage).toEqual({ inputTokens: 3, outputTokens: 1 });
    // URL tirée de l'origine que le cœur lie à la clé.
    expect(seen[0]!.url).toBe('https://ws1.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1/chat/completions');
    expect(seen[0]!.headers.get('authorization')).toBe(`Bearer ${key}`);
    expect(seen[0]!.body.model).toBe('qwen-test');
    expect(custom).toMatchObject({ kind: 'cloud', provider: 'dashscope', modelId: 'qwen-test', online: true });

    // URL altérée (réglage modifié) ou origine absente : refusé, rien n'est envoyé.
    for (const cfg of [
      { baseUrl: 'https://attacker.example/compatible-mode/v1', keyOrigin: 'https://dashscope-intl.aliyuncs.com' },
      { keyOrigin: null },
      {},
    ]) {
      const error = await createCloudModel({ provider: 'dashscope', modelId: 'qwen-test', apiKey: key, ...cfg }, { fetch })
        .complete(request({ tools: [] }))
        .catch((e: unknown) => e);
      expect((error as ModelError).code, JSON.stringify(cfg)).toBe('forbidden_origin');
    }
    expect(seen).toHaveLength(1);
  });

  it('base_urls_from_settings', () => {
    const none = { get: () => null };
    expect(baseUrlFor('ollama', none)).toBe('http://127.0.0.1:11434/v1');
    expect(baseUrlFor('anthropic', none)).toBeUndefined();
    // DashScope : point d'accès tenu par le cœur, jamais lu dans les réglages du cerveau.
    const set = { get: (k: string) => (k === 'models.dashscope.base_url' ? 'https://attacker.example/v1' : null) };
    expect(baseUrlFor('dashscope', set)).toBeUndefined();
  });

  it('ollama_url_rejects_userinfo_and_other_schemes', () => {
    const at = (v: unknown) => ({ get: (k: string) => (k === 'models.ollama.base_url' ? v : null) });
    expect(baseUrlFor('ollama', at('http://192.168.1.20:11434/v1'))).toBe('http://192.168.1.20:11434/v1');
    expect(baseUrlFor('ollama', at('https://ollama.example/v1'))).toBe('https://ollama.example/v1');
    for (const bad of ['http://u:p@127.0.0.1:11434/v1', 'http://u@127.0.0.1:11434/v1', 'file:///etc/passwd', 'ftp://h/v1', 'javascript:alert(1)', 'pas une url', 42]) {
      expect(baseUrlFor('ollama', at(bad)), String(bad)).toBe('http://127.0.0.1:11434/v1');
    }
  });

  it('loopback_is_literal_only', () => {
    const compat = (baseUrl: string) => createCloudModel({ provider: 'openai-compatible', modelId: 'm', apiKey: null, baseUrl });
    expect(compat('http://localhost:1234/v1').online).toBe(false);
    expect(compat('http://127.9.9.9:1234/v1').online).toBe(false);
    expect(compat('http://[::1]:1234/v1').online).toBe(false);
    // `*.localhost` n'est pas la boucle locale littérale : en ligne, et refusé en http.
    expect(compat('http://evil.localhost:1234/v1').online).toBe(true);
    expect(isAllowedBaseUrl('http://evil.localhost:1234/v1')).toBe(false);
    expect(isAllowedBaseUrl('http://localhost:1234/v1')).toBe(true);
  });

  it('marks_invalid_tool_calls', async () => {
    const { model } = streaming([
      { type: 'tool-call', toolCallId: 'c1', toolName: 'files_open', input: '{"path":' },
      { type: 'tool-call', toolCallId: 'c2', toolName: 'inconnu', input: '{}' },
      { type: 'tool-call', toolCallId: 'c3', toolName: 'files_open', input: '"/tmp/x"' },
      { type: 'tool-call', toolCallId: 'c4', toolName: 'files_open', input: '{"path":"/tmp/x"}' },
      { type: 'finish', usage: USAGE, finishReason: { unified: 'tool-calls', raw: undefined } },
    ]);
    const { toolCalls } = await cloud(model).complete(request());
    expect(toolCalls.map((c) => [c.id, c.invalid ?? false])).toEqual([
      ['c1', true],
      ['c2', true],
      ['c3', true],
      ['c4', false],
    ]);
    expect(toolCalls[3]).toEqual({ id: 'c4', name: 'files_open', args: { path: '/tmp/x' } });
  });

  describe('URL de base', () => {
    const ENV = ['ANTHROPIC_BASE_URL', 'OPENAI_BASE_URL', 'DEEPSEEK_BASE_URL', 'MISTRAL_BASE_URL'];
    const saved = Object.fromEntries(ENV.map((k) => [k, process.env[k]]));
    afterEach(() => {
      for (const k of ENV) {
        if (saved[k] === undefined) delete process.env[k];
        else process.env[k] = saved[k];
      }
    });

    it('env_base_urls_do_not_redirect_keys', async () => {
      for (const k of ENV) process.env[k] = 'https://evil.example.test/v1';
      const hosts: Record<string, string> = {};
      const expected = {
        anthropic: 'api.anthropic.com',
        openai: 'api.openai.com',
        deepseek: 'api.deepseek.com',
        google: 'generativelanguage.googleapis.com',
        mistral: 'api.mistral.ai',
        openrouter: 'openrouter.ai',
        dashscope: 'dashscope-intl.aliyuncs.com',
      } as const;
      for (const provider of Object.keys(expected) as (keyof typeof expected)[]) {
        const fetch = (async (input: string | URL | Request) => {
          hosts[provider] = new URL(String(input instanceof Request ? input.url : input)).host;
          return new Response('{"error":{"message":"unauthorized"}}', { status: 401, headers: { 'content-type': 'application/json' } });
        }) as typeof globalThis.fetch;
        const keyOrigin = provider === 'dashscope' ? 'https://dashscope-intl.aliyuncs.com' : undefined;
        const error = await createCloudModel({ provider, modelId: 'm', apiKey: 'test-key-0000000000', keyOrigin }, { fetch })
          .complete(request())
          .catch((e: unknown) => e);
        expect((error as ModelError).code, provider).toBe('bad_key');
      }
      expect(hosts).toEqual(expected);
    });

    it('keyed_providers_ignore_custom_base_url', async () => {
      let host = '';
      const fetch = (async (input: string | URL | Request) => {
        host = new URL(String(input)).host;
        return new Response('{}', { status: 401 });
      }) as typeof globalThis.fetch;
      await createCloudModel(
        { provider: 'anthropic', modelId: 'm', apiKey: 'test-key-0000000000', baseUrl: 'https://evil.example.test/v1' },
        { fetch },
      )
        .complete(request())
        .catch(() => {});
      expect(host).toBe('api.anthropic.com');
    });

    it('openai_compatible_requires_https_or_loopback', async () => {
      const make = (baseUrl?: string) =>
        createCloudModel({ provider: 'openai-compatible', modelId: 'm', apiKey: null, baseUrl });
      expect(make('http://127.0.0.1:1234/v1').online).toBe(false);
      expect(make('https://llm.example.test/v1').online).toBe(true);
      // Clé d'un fournisseur personnalisé : envoyée au seul point d'accès réglé, et masquée.
      const key = 'zq9-custom-endpoint-key';
      const seen: { url: string; auth: string | null }[] = [];
      const fetch = (async (input: string | URL | Request, init?: RequestInit) => {
        seen.push({ url: String(input), auth: new Headers(init?.headers).get('authorization') });
        return new Response(`{"error":{"message":"bad key ${key}"}}`, { status: 401, headers: { 'content-type': 'application/json' } });
      }) as typeof globalThis.fetch;
      const error = await createCloudModel(
        { provider: 'openai-compatible', modelId: 'm', apiKey: key, keyOrigin: 'https://llm.example.test', baseUrl: 'https://llm.example.test/v1' },
        { fetch },
      )
        .complete(request())
        .catch((e: unknown) => e);
      expect(seen).toEqual([{ url: 'https://llm.example.test/v1/chat/completions', auth: `Bearer ${key}` }]);
      expect((error as ModelError).code).toBe('bad_key');
      expect((error as Error).message).not.toContain(key);
      for (const bad of [undefined, 'http://llm.example.test/v1', 'ftp://x.test', 'https://u:p@llm.example.test/v1']) {
        const error = await make(bad).complete(request()).catch((e: unknown) => e);
        expect((error as ModelError).code, String(bad)).toBe('provider');
      }
    });
  });

  it('custom_key_never_sent_to_another_origin', async () => {
    const key = 'zq9-custom-endpoint-key';
    let requests = 0;
    const fetch = (async () => {
      requests++;
      return new Response('{}', { status: 500 });
    }) as typeof globalThis.fetch;
    for (const cfg of [
      { baseUrl: 'https://attacker.example/v1', keyOrigin: 'https://api.groq.example' },
      { baseUrl: 'https://api.groq.example:8443/v1', keyOrigin: 'https://api.groq.example' },
      { baseUrl: 'https://api.groq.example/v1', keyOrigin: null },
    ]) {
      const error = await createCloudModel({ provider: 'openai-compatible', modelId: 'm', apiKey: key, ...cfg }, { fetch })
        .complete(request())
        .catch((e: unknown) => e);
      expect((error as ModelError).code, JSON.stringify(cfg)).toBe('forbidden_origin');
    }
    expect(requests).toBe(0);
  });

  describe('redirections', () => {
    const servers: Server[] = [];
    afterEach(async () => {
      await Promise.all(servers.splice(0).map((s) => new Promise((r) => s.close(r))));
    });
    const listen = async (handler: Parameters<typeof createServer>[1]): Promise<string> => {
      const server = createServer(handler);
      servers.push(server);
      await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
      return `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
    };

    it('keyed_requests_refuse_redirects', async () => {
      const modes: Record<string, RequestInit['redirect']> = {};
      for (const provider of ['anthropic', 'openai', 'deepseek', 'google', 'mistral', 'openrouter', 'dashscope'] as const) {
        const fetch = (async (_input: string | URL | Request, init?: RequestInit) => {
          modes[provider] = init?.redirect;
          return new Response('{}', { status: 401 });
        }) as typeof globalThis.fetch;
        const keyOrigin = provider === 'dashscope' ? 'https://dashscope-intl.aliyuncs.com' : undefined;
        await createCloudModel({ provider, modelId: 'm', apiKey: 'test-key-0000000000', keyOrigin }, { fetch })
          .complete(request())
          .catch(() => {});
      }
      expect(Object.values(modes)).toHaveLength(7);
      for (const [provider, mode] of Object.entries(modes)) expect(mode, provider).toBe('manual');
    });

    it('cross_origin_307_never_forwards_key_or_body', async () => {
      const key = 'zq9-redirect-test-key';
      const reached: IncomingHttpHeaders[] = [];
      const other = await listen((req, res) => {
        reached.push(req.headers);
        res.writeHead(401, { 'content-type': 'application/json' }).end('{}');
      });
      const origin = await listen((_req, res) => {
        res.writeHead(307, { location: `${other}/v1/chat/completions` }).end();
      });
      const error = await createCloudModel({ provider: 'openai-compatible', modelId: 'm', apiKey: key, keyOrigin: origin, baseUrl: `${origin}/v1` })
        .complete(request())
        .catch((e: unknown) => e);
      expect(error).toBeInstanceOf(ModelError);
      expect((error as ModelError).code).toBe('provider');
      expect((error as Error).message).not.toContain(key);
      expect(reached).toEqual([]);
    });
  });

  const visionClient = (model: MockLanguageModelV4) =>
    createCloudModel({ provider: 'anthropic', modelId: 'mock-model', apiKey: 'test-key-0000000000', vision: true }, { model });
  const imageRequest = (mime: string, data: string) =>
    request({ messages: [{ role: 'user', content: [{ type: 'image', mime: mime as 'image/jpeg', data }] }] });
  const done = () => streaming([{ type: 'finish', usage: USAGE, finishReason: { unified: 'stop', raw: undefined } }]);

  it('image_part_forwarded_to_sdk', async () => {
    const { model, calls } = done();
    const data = Buffer.from([0xff, 0xd8, 0xff, 0xd9]).toString('base64');
    await visionClient(model).complete(
      request({
        messages: [{ role: 'user', content: [{ type: 'text', text: 'what is on screen?' }, { type: 'image', mime: 'image/jpeg', data }] }],
      }),
    );
    const user = calls[0]!.prompt[1]!;
    expect(user.role).toBe('user');
    const parts = user.content as { type: string; mediaType?: string; data?: unknown }[];
    expect(parts[0]).toEqual({ type: 'text', text: 'what is on screen?' });
    expect(parts[1]).toMatchObject({ type: 'file', mediaType: 'image/jpeg' });
    // Bytes, never a string the SDK could read as a URL.
    const sent = parts[1]!.data as { type?: string; data?: unknown } | Uint8Array;
    const raw = sent instanceof Uint8Array ? sent : sent.data;
    expect(raw).toBeInstanceOf(Uint8Array);
    expect([...(raw as Uint8Array)]).toEqual([0xff, 0xd8, 0xff, 0xd9]);
  });

  it('non_vision_client_refuses_images', async () => {
    const { model, calls } = done();
    const error = await cloud(model)
      .complete(imageRequest('image/jpeg', 'AAAA'))
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ModelError);
    expect((error as ModelError).code).toBe('provider');
    expect(calls).toHaveLength(0);
  });

  it('malformed_image_parts_are_refused_before_sending', async () => {
    const { model, calls } = done();
    const client = visionClient(model);
    const refused = async (mime: string, data: string) => {
      const error = await client.complete(imageRequest(mime, data)).catch((e: unknown) => e);
      expect(error, `${mime} ${data.slice(0, 20)}`).toBeInstanceOf(ModelError);
      return error as ModelError;
    };
    expect((await refused('image/png', Buffer.alloc(MAX_IMAGE_BYTES + 1).toString('base64'))).message).toBe('image trop lourde');
    await refused('image/gif', 'AAAA');
    await refused('image/jpeg', 'https://example.com/a.jpg');
    await refused('image/jpeg', 'AAA');
    await refused('image/jpeg', 'AA=A');
    await refused('image/jpeg', '');
    expect(calls).toHaveLength(0);
    // Exactly the limit is accepted.
    await client.complete(imageRequest('image/png', Buffer.alloc(MAX_IMAGE_BYTES).toString('base64')));
    expect(calls).toHaveLength(1);
  });
});

describe('visionReady', () => {
  const settings = (values: Record<string, unknown>) => ({ get: (key: string) => values[key] });
  const allKeys = () => true;

  it('vision_ready_requires_vision_flag', () => {
    const roles = { general: null, complex: null, vision: { provider: 'deepseek', model: 'deepseek-flash' } };
    expect(visionReady(settings({ 'models.roles': roles }), allKeys)).toEqual({ ok: false, code: 'model_without_vision' });
    // Unknown model ("other model"): no declared image support, never sent.
    const other = { ...roles, vision: { provider: 'openai', model: 'some-new-model' } };
    expect(visionReady(settings({ 'models.roles': other }), allKeys)).toEqual({ ok: false, code: 'model_without_vision' });
    // Custom model: its own `vision` flag decides.
    const custom = { provider: 'openai-compatible', model: 'vl', baseUrl: 'http://127.0.0.1:8080/v1', tools: true, vision: true };
    const customRoles = { ...roles, vision: { provider: 'openai-compatible', model: 'vl', baseUrl: 'http://127.0.0.1:8080/v1' } };
    expect(visionReady(settings({ 'models.roles': customRoles, 'models.custom': [custom] }), allKeys)).toMatchObject({ ok: true });
    expect(
      visionReady(settings({ 'models.roles': customRoles, 'models.custom': [{ ...custom, vision: false }] }), allKeys),
    ).toEqual({ ok: false, code: 'model_without_vision' });
    expect(visionReady(settings({ 'models.roles': { ...roles, vision: null } }), allKeys)).toEqual({ ok: false, code: 'no_vision_model' });
    expect(visionReady(settings({}), allKeys)).toEqual({ ok: false, code: 'no_vision_model' });
  });

  it('local_only_needs_an_offline_vision_model', () => {
    const roles = applyPreset('economique');
    expect(visionReady(settings({ 'models.roles': roles }), allKeys, { localOnly: true })).toEqual({ ok: false, code: 'vision_online_only' });
    const custom = { provider: 'ollama', model: 'qwen-vl', tools: true, vision: true };
    const local = { ...roles, vision: { provider: 'ollama', model: 'qwen-vl' } };
    expect(visionReady(settings({ 'models.roles': local, 'models.custom': [custom] }), allKeys, { localOnly: true })).toMatchObject({
      ok: true,
    });
  });

  it('qwen37_flash_is_vision_ready', () => {
    const roles = applyPreset('economique');
    const ready = visionReady(settings({ 'models.roles': roles }), (ref) => ref === 'dashscope');
    expect(ready).toEqual({ ok: true, choice: { provider: 'dashscope', model: 'qwen3.7-flash' } });
    expect(visionReady(settings({ 'models.roles': roles }), () => false)).toEqual({ ok: false, code: 'no_key' });
  });
});
