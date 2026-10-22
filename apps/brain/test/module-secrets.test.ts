import { spawn } from 'node:child_process';
import { PassThrough } from 'node:stream';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { RpcServer } from '../src/rpc/server.js';
import { SecretStore } from '../src/secrets/store.js';
import { moduleSecretEntry } from '../src/secrets/providers.js';
import { clearKnownSecrets, redact } from '../src/log/redact.js';
import { log } from '../src/log.js';
import { moduleEnv } from '../src/modules/sandbox.js';
import { moduleHttpAuth, moduleSecretEnv, moduleSecrets } from '../src/modules/supervisor.js';

const FIXTURE = path.join(path.dirname(fileURLToPath(import.meta.url)), 'fixtures/argv-env-server.mjs');

/** A fake core answering `secrets.get` from `vault` (entry name → value, origin). */
function setup(vault: Record<string, { value: string; origin?: string }>) {
  const input = new PassThrough();
  const output = new PassThrough();
  const server = new RpcServer(input, output);
  server.markInitialized();
  server.start();
  const requests: string[] = [];
  let buf = '';
  output.setEncoding('utf8');
  output.on('data', (d: string) => {
    buf += d;
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      const msg = JSON.parse(buf.slice(0, i));
      buf = buf.slice(i + 1);
      requests.push(msg.params.name);
      const hit = vault[msg.params.name];
      const result = hit ? { value: hit.value, ...(hit.origin ? { origin: hit.origin } : {}) } : { value: null };
      input.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result }) + '\n');
    }
  });
  return { requests, store: new SecretStore(server) };
}

afterEach(() => {
  clearKnownSecrets();
  vi.restoreAllMocks();
});

describe('module secrets', () => {
  it('entry_name_mirrors_core', () => {
    expect(moduleSecretEntry('mail', 'API_KEY')).toBe('module-secret:mail:API_KEY');
    for (const [slug, name] of [
      ['m', 'K'],
      ['mail1', 'K'],
      ['a'.repeat(17), 'K'],
      ['mail', 'key'],
      ['mail', '_K'],
      ['mail', 'A:B'],
      ['mail', 'A' + 'B'.repeat(64)],
    ]) {
      expect(() => moduleSecretEntry(slug, name)).toThrow();
    }
  });

  it('module_secret_registered_for_redaction', async () => {
    const t = setup({ 'module-secret:mail:API_KEY': { value: 'zq9-module-secret-value' } });
    expect(await t.store.getModule('mail', 'API_KEY')).toEqual({ value: 'zq9-module-secret-value', origin: null });
    expect(redact('oops zq9-module-secret-value')).toBe('oops [secret]');
    expect(await moduleSecrets(t.store).get('mail', 'API_KEY')).toBe('zq9-module-secret-value');
    expect(t.requests).toEqual(['module-secret:mail:API_KEY']);
    // Malformed: rejected without asking the core.
    await expect(t.store.getModule('Mail', 'API_KEY')).rejects.toThrow();
    expect(t.requests).toHaveLength(1);
  });

  it('secret_never_in_argv_or_logs', async () => {
    const secret = 'zq9-stdio-module-secret';
    const t = setup({ 'module-secret:mail:API_KEY': { value: secret } });
    const secrets = await moduleSecretEnv(moduleSecrets(t.store), 'mail', ['API_KEY', 'MISSING']);
    expect(secrets).toEqual({ API_KEY: secret });
    const env = moduleEnv({ moduleDir: '/tmp/m', tmpDir: '/tmp/t', proxy: null, declared: {}, secrets });
    const child = spawn(process.execPath, [FIXTURE, '--flag'], { env });
    let out = '';
    let err = '';
    child.stdout.on('data', (d) => (out += d));
    child.stderr.on('data', (d) => (err += d));
    await new Promise((r) => child.on('close', r));
    const seen = JSON.parse(out);
    expect(seen.envNames).toContain('API_KEY');
    expect(JSON.stringify(seen.argv)).not.toContain(secret);
    // The server leaks it on stderr; the brain's log of that stderr shows only the mask.
    const spy = vi.spyOn(process.stderr, 'write').mockImplementation(() => true);
    log.warn('module mail stderr:', err);
    const printed = spy.mock.calls.map((c) => String(c[0])).join('');
    expect(err).toContain(secret);
    expect(printed).toContain('using key [secret]');
    expect(printed).not.toContain(secret);
  });

  it('origin_bound_secret_never_in_stdio_env', async () => {
    const t = setup({
      'module-secret:notes:API_KEY': { value: 'zq9-bound-http-secret', origin: 'https://mcp.notes.example' },
      'module-secret:notes:LOCAL_KEY': { value: 'zq9-local-stdio-secret' },
    });
    expect(await moduleSecrets(t.store).get('notes', 'API_KEY')).toBeNull();
    expect(await moduleSecretEnv(moduleSecrets(t.store), 'notes', ['API_KEY', 'LOCAL_KEY'])).toEqual({
      LOCAL_KEY: 'zq9-local-stdio-secret',
    });
  });

  it('http_secret_not_sent_to_other_origin', async () => {
    const t = setup({
      'module-secret:notes:API_KEY': { value: 'zq9-http-module-secret', origin: 'https://mcp.notes.example' },
    });
    const header = { header: 'Authorization', name: 'API_KEY', scheme: 'Bearer' } as const;
    expect(await moduleHttpAuth(t.store, 'notes', header, 'https://mcp.notes.example/mcp')()).toEqual({
      name: 'Authorization',
      value: 'Bearer zq9-http-module-secret',
    });
    // Configured URL on another origin than the one the core bound: no header at all.
    for (const url of ['https://evil.example/mcp', 'https://mcp.notes.example:8443/mcp', 'http://mcp.notes.example/mcp']) {
      expect(await moduleHttpAuth(t.store, 'notes', header, url)()).toBeNull();
    }
    // X-Api-Key without a scheme; an unbound (stdio) secret is never sent over HTTP.
    expect(
      await moduleHttpAuth(t.store, 'notes', { header: 'X-Api-Key', name: 'API_KEY', scheme: null }, 'https://mcp.notes.example/x')(),
    ).toEqual({ name: 'X-Api-Key', value: 'zq9-http-module-secret' });
    const u = setup({ 'module-secret:mail:API_KEY': { value: 'zq9-unbound-secret' } });
    expect(await moduleHttpAuth(u.store, 'mail', header, 'https://mail.example/mcp')()).toBeNull();
  });
});
