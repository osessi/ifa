import { PassThrough } from 'node:stream';
import { coreMethods } from '@ifa/protocol';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { clearKnownSecrets, redact } from '../src/log/redact.js';
import { httpFetch, McpAuthError } from '../src/modules/mcp.js';
import { moduleOAuthAuth } from '../src/modules/supervisor.js';
import { RpcServer } from '../src/rpc/server.js';
import { moduleOAuthAccessEntry } from '../src/secrets/providers.js';
import { SecretStore } from '../src/secrets/store.js';

/** A fake core answering `secrets.get` from `vault`, which the test may change (a refresh). */
function setup(vault: Record<string, { value: string | null; origin?: string }>) {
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
  return { requests, vault, store: new SecretStore(server) };
}

afterEach(() => {
  clearKnownSecrets();
  vi.restoreAllMocks();
});

describe('module OAuth access token', () => {
  it('entry_name_mirrors_core', () => {
    expect(moduleOAuthAccessEntry('notes')).toBe('module-oauth:notes:access');
    for (const slug of ['n', 'notes1', 'a:b', 'Notes']) expect(() => moduleOAuthAccessEntry(slug)).toThrow();
  });

  it('bearer_only_to_bound_origin', async () => {
    const t = setup({ 'module-oauth:notes:access': { value: 'zq9-oauth-access-one', origin: 'https://mcp.notes.example' } });
    expect(await moduleOAuthAuth(t.store, 'notes', 'https://mcp.notes.example/mcp')()).toEqual({
      name: 'Authorization',
      value: 'Bearer zq9-oauth-access-one',
    });
    // Registered for log redaction.
    expect(redact('token zq9-oauth-access-one')).not.toContain('zq9-oauth-access-one');
    // Another origin (or none bound): no header.
    expect(await moduleOAuthAuth(t.store, 'notes', 'https://other.example/mcp')()).toBeNull();
    t.vault['module-oauth:notes:access'] = { value: 'zq9-oauth-access-one' };
    expect(await moduleOAuthAuth(t.store, 'notes', 'https://mcp.notes.example/mcp')()).toBeNull();
    // Never cached: a token the core refreshed is the one sent.
    t.vault['module-oauth:notes:access'] = { value: 'zq9-oauth-access-two', origin: 'https://mcp.notes.example' };
    expect((await moduleOAuthAuth(t.store, 'notes', 'https://mcp.notes.example/mcp')())?.value).toBe('Bearer zq9-oauth-access-two');
    // The refresh token and client secret are never asked for.
    expect(t.requests.every((n) => n === 'module-oauth:notes:access')).toBe(true);
  });

  it('401_twice_marks_needs_sign_in', async () => {
    const t = setup({ 'module-oauth:notes:access': { value: 'zq9-oauth-stale', origin: 'https://mcp.notes.example' } });
    const sent: (string | null)[] = [];
    const fetch = httpFetch(
      { url: 'https://mcp.notes.example/mcp', local: false, auth: moduleOAuthAuth(t.store, 'notes', 'https://mcp.notes.example/mcp'), authKind: 'oauth' },
      {
        fetch: async (_url, init) => {
          sent.push(new Headers(init.headers).get('authorization'));
          return new Response(null, { status: 401 });
        },
        resolve: async () => ['93.184.215.14'],
      },
    );
    const err = await fetch('https://mcp.notes.example/mcp', { method: 'POST' }).catch((e) => e);
    expect(err).toBeInstanceOf(McpAuthError);
    expect(err.status).toBe('needs_sign_in');
    // A fresh token was asked from the core for the retry.
    expect(sent).toEqual(['Bearer zq9-oauth-stale', 'Bearer zq9-oauth-stale']);
    expect(t.requests).toHaveLength(2);
  });

  it('status_shape_matches_core', () => {
    const { params, result } = coreMethods['oauth.status'];
    expect(params.safeParse({ slug: 'notes' }).success).toBe(true);
    expect(params.safeParse({ slug: '../x' }).success).toBe(false);
    // What `CoreApi::oauth_status` serialises.
    expect(result.safeParse({ signedIn: true, scopes: ['notes.read'], expiresAt: 1_900_000_000 }).success).toBe(true);
    expect(result.safeParse({ signedIn: false, scopes: [], expiresAt: null }).success).toBe(true);
  });

  it('no_token_from_core_sends_no_header', async () => {
    // A refresh that failed in the core: `null`, no header, the server answers 401.
    const t = setup({ 'module-oauth:notes:access': { value: null, origin: 'https://mcp.notes.example' } });
    expect(await moduleOAuthAuth(t.store, 'notes', 'https://mcp.notes.example/mcp')()).toBeNull();
  });
});
