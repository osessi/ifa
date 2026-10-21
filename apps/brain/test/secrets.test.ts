import { PassThrough } from 'node:stream';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { RpcServer } from '../src/rpc/server.js';
import { SecretStore } from '../src/secrets/store.js';
import { clearKnownSecrets, redact, registerSecret } from '../src/log/redact.js';
import { log } from '../src/log.js';

function setup(value: string | null = 'zq9-not-a-recognizable-key', origin?: string) {
  const input = new PassThrough();
  const output = new PassThrough();
  const server = new RpcServer(input, output);
  server.markInitialized();
  server.start();
  const requests: any[] = [];
  let buf = '';
  output.setEncoding('utf8');
  output.on('data', (d: string) => {
    buf += d;
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      const msg = JSON.parse(buf.slice(0, i));
      buf = buf.slice(i + 1);
      requests.push(msg);
      input.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: origin ? { value, origin } : { value } }) + '\n');
    }
  });
  const flush = () => new Promise((r) => setImmediate(r));
  return { server, input, requests, flush, store: new SecretStore(server) };
}

afterEach(() => {
  clearKnownSecrets();
  vi.restoreAllMocks();
});

describe('SecretStore', () => {
  it('secret_cached_until_changed', async () => {
    const t = setup();
    expect(await t.store.get('anthropic')).toBe('zq9-not-a-recognizable-key');
    expect(await t.store.get('anthropic')).toBe('zq9-not-a-recognizable-key');
    expect(t.requests).toHaveLength(1);
    expect(t.requests[0]).toMatchObject({
      method: 'secrets.get',
      params: { name: 'provider.anthropic.api_key' },
    });
    t.input.write(
      JSON.stringify({
        jsonrpc: '2.0',
        method: 'secrets.changed',
        params: { name: 'provider.anthropic.api_key' },
      }) + '\n',
    );
    await t.flush();
    await t.flush();
    await t.store.get('anthropic');
    expect(t.requests).toHaveLength(2);
  });

  it('missing_key_is_null', async () => {
    const t = setup(null);
    expect(await t.store.get('openai')).toBeNull();
  });

  it('custom_provider_key_fetched_like_builtins_and_masked', async () => {
    const t = setup('zq9-custom-endpoint-key', 'https://api.groq.example');
    const bound = { value: 'zq9-custom-endpoint-key', origin: 'https://api.groq.example' };
    expect(await t.store.getCustom('groq-1')).toEqual(bound);
    expect(await t.store.getCustom('groq-1')).toEqual(bound);
    expect(t.requests).toHaveLength(1);
    expect(t.requests[0]).toMatchObject({ method: 'secrets.get', params: { name: 'provider-key:custom:groq-1' } });
    expect(redact('401 zq9-custom-endpoint-key')).toBe('401 [secret]');
    // Invalidé par la notification du cœur, comme les fournisseurs intégrés.
    t.input.write(
      JSON.stringify({ jsonrpc: '2.0', method: 'secrets.changed', params: { name: 'provider-key:custom:groq-1' } }) + '\n',
    );
    await t.flush();
    await t.flush();
    await t.store.getCustom('groq-1');
    expect(t.requests).toHaveLength(2);
  });

  it('builtin_entry_carries_core_origin', async () => {
    const t = setup('sk-dash-test-0000000', 'https://dashscope-intl.aliyuncs.com');
    expect(await t.store.entry('dashscope')).toEqual({ value: 'sk-dash-test-0000000', origin: 'https://dashscope-intl.aliyuncs.com' });
    expect(await t.store.get('dashscope')).toBe('sk-dash-test-0000000');
    const u = setup('sk-openai-test-00000');
    expect(await u.store.entry('openai')).toEqual({ value: 'sk-openai-test-00000', origin: null });
  });

  it('malformed_custom_slug_never_requested', async () => {
    const t = setup('x');
    for (const slug of ['', 'Groq', '../db-key', 'a:b', 'a'.repeat(33)]) {
      await expect(t.store.getCustom(slug)).rejects.toThrow();
    }
    await t.flush();
    expect(t.requests).toHaveLength(0);
  });

  it('obtained_value_is_registered_for_redaction', async () => {
    const t = setup('zq9-not-a-recognizable-key');
    await t.store.get('anthropic');
    expect(redact('oops zq9-not-a-recognizable-key here')).toBe('oops [secret] here');
  });
});

describe('redact', () => {
  it('redact_masks_known_and_patterns', () => {
    registerSecret('zq9-not-a-recognizable-key');
    expect(redact('401 for key sk-ant-abcdefghijklmnopqrstu')).toBe('401 for key [secret]');
    expect(redact('bad zq9-not-a-recognizable-key!')).toBe('bad [secret]!');
    expect(redact('sk-abcdefghijklmnop1234')).toBe('[secret]');
    expect(redact('k=AIzaSyA1234567890abcdefghij')).toBe('k=[secret]');
    expect(redact('Authorization: Bearer abc.def-123')).toBe('Authorization: [secret]');
    expect(redact('rien à masquer')).toBe('rien à masquer');
  });

  it('masks_json_escaped_form_of_known_values', () => {
    const key = 'zq9"not\\a-recognizable';
    registerSecret(key);
    const line = JSON.stringify({ key });
    expect(line).not.toContain(key);
    expect(redact(line)).toBe('{"key":"[secret]"}');
    expect(redact(`raw ${key}`)).toBe('raw [secret]');
  });

  it('ignores_too_short_values', () => {
    registerSecret('ab');
    expect(redact('abab')).toBe('abab');
  });
});

describe('RpcServer notifications', () => {
  it('every_subscriber_of_a_notification_is_called', async () => {
    const t = setup();
    const seen: string[] = [];
    t.server.onNotification('secrets.changed', ({ name }) => {
      seen.push(`a:${name}`);
    });
    t.server.onNotification('secrets.changed', ({ name }) => {
      seen.push(`b:${name}`);
    });
    t.input.write(
      JSON.stringify({ jsonrpc: '2.0', method: 'secrets.changed', params: { name: 'provider.openai.api_key' } }) +
        '\n',
    );
    await t.flush();
    await t.flush();
    expect(seen).toEqual(['a:provider.openai.api_key', 'b:provider.openai.api_key']);
  });

  it('a_failing_subscriber_does_not_stop_the_others', async () => {
    const t = setup();
    vi.spyOn(process.stderr, 'write').mockImplementation(() => true);
    const seen: string[] = [];
    t.server.onNotification('secrets.changed', () => {
      throw new Error('boom');
    });
    t.server.onNotification('secrets.changed', ({ name }) => {
      seen.push(name);
    });
    t.input.write(
      JSON.stringify({ jsonrpc: '2.0', method: 'secrets.changed', params: { name: 'provider.openai.api_key' } }) +
        '\n',
    );
    await t.flush();
    await t.flush();
    expect(seen).toEqual(['provider.openai.api_key']);
  });
});

describe('log', () => {
  it('log_never_prints_secret', () => {
    const key = 'zq9-not-a-recognizable-key';
    registerSecret(key);
    const spy = vi.spyOn(process.stderr, 'write').mockImplementation(() => true);
    log.error(new Error('bad key ' + key));
    log.info('plain', { k: key });
    const printed = spy.mock.calls.map((c) => String(c[0])).join('');
    expect(printed).toContain('bad key');
    expect(printed).not.toContain(key);
  });
});
