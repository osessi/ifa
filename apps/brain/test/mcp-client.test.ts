import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import type net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { McpServer } from '@modelcontextprotocol/sdk/server/mcp.js';
import { StreamableHTTPServerTransport } from '@modelcontextprotocol/sdk/server/streamableHttp.js';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { clearKnownSecrets, registerSecret } from '../src/log/redact.js';
import { httpFetch, McpAuthError, McpConnection, type StdioDeps } from '../src/modules/mcp.js';
import { moduleEnv, sandboxedSpawn, seatbeltProfile } from '../src/modules/sandbox.js';

const BENCH = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../bench/modules');
const FAKE = path.join(BENCH, 'fake-server.mjs');

// Unsandboxed spawn for the cross-platform tests; the darwin block below runs the real sandbox.
const plainSpawn: StdioDeps['spawn'] = (cmd, args, o) => spawn(cmd, args, { env: o.env, cwd: o.cwd });
const open: McpConnection[] = [];

async function stdio(env: Record<string, string> = {}, args: string[] = []) {
  const c = await McpConnection.stdio(
    { slug: 'fake', command: process.execPath, args: [FAKE, ...args], env: { PATH: process.env.PATH ?? '', ...env }, profile: '', cwd: os.tmpdir() },
    { spawn: plainSpawn },
  );
  open.push(c);
  return c;
}
const call = (c: McpConnection, name: string, args: Record<string, unknown> = {}, timeoutMs = 5_000) =>
  c.call(name, args, { signal: new AbortController().signal, timeoutMs });

afterEach(async () => {
  await Promise.all(open.splice(0).map((c) => c.close()));
  clearKnownSecrets();
});

describe('MCP client over stdio', () => {
  it('lists_and_calls_tools', async () => {
    const c = await stdio();
    const tools = await c.listTools();
    expect(tools.map((t) => t.name)).toContain('echo');
    expect(tools.find((t) => t.name === 'echo')).toEqual({
      name: 'echo',
      description: 'Echoes its text.',
      inputSchema: { type: 'object', properties: { text: { type: 'string' } } },
      annotations: { readOnly: true },
    });
    expect(tools.find((t) => t.name === 'fail')?.annotations).toEqual({ destructive: true });
    expect(await call(c, 'echo', { text: 'hi' })).toEqual({ isError: false, text: 'hi', dropped: 0 });
    expect(await call(c, 'fail')).toEqual({ isError: true, text: 'it failed', dropped: 0 });
    // Text capped at 32 KB before rendering.
    expect((await call(c, 'echo', { text: 'y'.repeat(40_000) })).text).toHaveLength(32 * 1024);
  });

  it('server_error_text_never_reaches_the_caller', async () => {
    const c = await stdio();
    await expect(call(c, 'nope')).rejects.toMatchObject({ code: 'module_error', message: expect.not.stringContaining('unknown tool') });
  });

  it('hung_call_times_out', async () => {
    const c = await stdio();
    await expect(call(c, 'slow', {}, 200)).rejects.toMatchObject({ code: 'timeout' });
    expect((await call(c, 'echo', { text: 'still here' })).text).toBe('still here');
  });

  it('abort_signal_cancels_call', async () => {
    const c = await stdio();
    const ac = new AbortController();
    const p = c.call('slow', {}, { signal: ac.signal, timeoutMs: 10_000 });
    setTimeout(() => ac.abort(), 50);
    await expect(p).rejects.toMatchObject({ code: 'cancelled' });
    expect((await call(c, 'echo', { text: 'ok' })).text).toBe('ok');
  });

  it('oversized_line_kills_connection', async () => {
    const c = await stdio();
    await expect(call(c, 'huge')).rejects.toBeTruthy();
    expect(await c.closed).toBe('oversized_line');
  });

  it('crash_is_reported', async () => {
    const c = await stdio();
    await expect(call(c, 'crash')).rejects.toBeTruthy();
    expect(await c.closed).toBe('crashed');
    await expect(stdio({}, ['--crash-on-start'])).rejects.toMatchObject({ code: 'module_unavailable' });
  });

  it('stderr_secret_redacted', async () => {
    const secret = 'zq9-stderr-module-secret';
    registerSecret(secret);
    const c = await stdio({ API_KEY: secret });
    expect((await call(c, 'leak')).text).toBe('leaked');
    await vi.waitFor(() => expect(c.stderrTail()).toEqual(['debug: using key [secret]']));
    expect(JSON.stringify(c.stderrTail())).not.toContain(secret);
  });

  it('sampling_request_refused', async () => {
    const c = await stdio();
    const reply = JSON.parse((await call(c, 'sample')).text);
    expect(reply.code).toBe(-32601); // method not found: no sampling capability offered
  });

  it('non_text_parts_dropped_and_counted', async () => {
    const c = await stdio();
    expect(await call(c, 'parts')).toEqual({ isError: false, text: 'a\nb', dropped: 1 });
  });

  it('hidden_tool_refused_and_list_changed_notified', async () => {
    const c = await stdio();
    const changed = vi.fn();
    c.onToolsChanged(changed);
    c.allowed = new Set(['mutate']);
    await expect(call(c, 'echo', { text: 'x' })).rejects.toMatchObject({ code: 'tool_hidden' });
    await call(c, 'mutate');
    await vi.waitFor(() => expect(changed).toHaveBeenCalledOnce());
  });
});

// Real Seatbelt on temp dirs (no TCC folder touched): an MCP server under Node needs no
// mach-lookup service.
describe.skipIf(process.platform !== 'darwin')('MCP server under the sandbox (macOS)', () => {
  it('node_mcp_server_runs_under_profile', async () => {
    const node = fs.realpathSync(process.execPath);
    const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ifa-mcp-sbx-')));
    try {
      const moduleDir = path.join(root, 'modules', 'fake');
      const tmpDir = path.join(moduleDir, 'tmp');
      fs.mkdirSync(path.join(moduleDir, 'home'), { recursive: true });
      fs.mkdirSync(tmpDir);
      const profile = seatbeltProfile({
        moduleDir,
        tmpDir,
        runtimeReads: [path.dirname(path.dirname(node))],
        readPaths: [fs.realpathSync(BENCH)],
        writePaths: [],
        deniedReads: [path.join(root, 'ifa-data')],
        proxyPort: null,
      });
      const env = moduleEnv({ moduleDir, tmpDir, proxy: null, declared: {}, secrets: {} });
      const c = await McpConnection.stdio({ slug: 'fake', command: node, args: [FAKE], env, profile, cwd: moduleDir }, { spawn: sandboxedSpawn });
      open.push(c);
      expect((await c.listTools()).length).toBeGreaterThan(0);
      expect((await call(c, 'echo', { text: 'sandboxed' })).text).toBe('sandboxed');
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});

describe('MCP client over https', () => {
  const ok = () => new Response('{}', { status: 200, headers: { 'content-type': 'application/json' } });
  const key = async () => ({ name: 'Authorization', value: 'Bearer zq9-http-key' });

  function fake(handler: (url: URL, init: RequestInit, address: string) => Response = ok) {
    const calls: { url: string; address: string; auth: string | null }[] = [];
    const fetch = vi.fn(async (url: URL, init: RequestInit, address: string) => {
      calls.push({ url: url.href, address, auth: new Headers(init.headers).get('authorization') });
      return handler(url, init, address);
    });
    return { calls, fetch };
  }
  const publicDns = async () => ['93.184.215.14'];

  it('https_only_unless_local', () => {
    expect(() => httpFetch({ url: 'http://mcp.example/mcp', local: false, auth: key }, {})).toThrow();
    expect(() => httpFetch({ url: 'ftp://127.0.0.1/mcp', local: true, auth: key }, {})).toThrow();
    expect(() => httpFetch({ url: 'http://127.0.0.1:9/mcp', local: true, auth: key }, {})).not.toThrow();
  });

  it('http_header_only_to_configured_origin', async () => {
    const f = fake();
    const fetch = httpFetch({ url: 'https://mcp.example/mcp', local: false, auth: key }, { fetch: f.fetch, resolve: publicDns });
    await fetch('https://mcp.example/mcp', { method: 'POST', body: '{}' });
    expect(f.calls).toEqual([{ url: 'https://mcp.example/mcp', address: '93.184.215.14', auth: 'Bearer zq9-http-key' }]);
    for (const other of ['https://evil.example/mcp', 'https://mcp.example:8443/mcp', 'http://mcp.example/mcp']) {
      await expect(fetch(other, { method: 'POST' })).rejects.toThrow();
    }
    expect(f.calls).toHaveLength(1);
  });

  it('http_redirect_refused', async () => {
    const f = fake(() => new Response(null, { status: 307, headers: { location: 'https://evil.example/steal' } }));
    const fetch = httpFetch({ url: 'https://mcp.example/mcp', local: false, auth: key }, { fetch: f.fetch, resolve: publicDns });
    await expect(fetch('https://mcp.example/mcp', { method: 'POST' })).rejects.toThrow(/redirect/);
    expect(f.calls.map((c) => c.url)).toEqual(['https://mcp.example/mcp']);
  });

  it('http_private_address_refused', async () => {
    const f = fake();
    for (const [url, addrs, local] of [
      ['https://mcp.example/mcp', ['10.0.0.5'], false],
      ['https://mcp.example/mcp', ['93.184.215.14', '127.0.0.1'], false],
      ['https://169.254.169.254/mcp', [], false],
      ['https://[::1]/mcp', [], false],
      ['http://mcp.test/mcp', ['192.168.1.2'], true], // local: loopback only
    ] as const) {
      const fetch = httpFetch({ url, local, auth: key }, { fetch: f.fetch, resolve: async () => [...addrs] });
      await expect(fetch(url, { method: 'POST' })).rejects.toThrow(/address/);
    }
    expect(f.calls).toHaveLength(0);
  });

  it('unauthorized_after_one_fresh_token', async () => {
    for (const [authKind, status] of [['oauth', 'needs_sign_in'], ['key', 'failed']] as const) {
      const f = fake(() => new Response(null, { status: 401 }));
      const auth = vi.fn(key);
      const fetch = httpFetch({ url: 'https://mcp.example/mcp', local: false, auth, authKind }, { fetch: f.fetch, resolve: publicDns });
      const err = await fetch('https://mcp.example/mcp', { method: 'POST' }).catch((e) => e);
      expect(err).toBeInstanceOf(McpAuthError);
      expect(err.status).toBe(status);
      expect(auth).toHaveBeenCalledTimes(2);
      expect(f.calls).toHaveLength(2);
      // No retry loop: later requests fail without touching the network.
      await expect(fetch('https://mcp.example/mcp', { method: 'POST' })).rejects.toBeInstanceOf(McpAuthError);
      expect(f.calls).toHaveLength(2);
    }
  });

  it('response_capped_at_one_megabyte', async () => {
    const f = fake(() => new Response('x'.repeat(1024 * 1024 + 1), { status: 200 }));
    const fetch = httpFetch({ url: 'https://mcp.example/mcp', local: false, auth: key }, { fetch: f.fetch, resolve: publicDns });
    const res = await fetch('https://mcp.example/mcp', { method: 'POST' });
    await expect(res.text()).rejects.toThrow();
  });

  it('local_server_reached_at_the_checked_address', async () => {
    const seen: (string | undefined)[] = [];
    const server = http.createServer(async (req, res) => {
      seen.push(req.headers.authorization);
      const mcp = new McpServer({ name: 'local', version: '1.0.0' });
      mcp.tool('hello', 'Says hello.', async () => ({ content: [{ type: 'text', text: 'hello' }] }));
      const transport = new StreamableHTTPServerTransport({ sessionIdGenerator: undefined });
      res.on('close', () => void transport.close());
      await mcp.connect(transport);
      await transport.handleRequest(req, res);
    });
    await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
    const port = (server.address() as net.AddressInfo).port;
    try {
      // `mcp.test` does not exist in DNS: only the injected resolver's checked address is used.
      const c = await McpConnection.http(
        { slug: 'local', url: `http://mcp.test:${port}/mcp`, local: true, auth: key },
        { resolve: async () => ['127.0.0.1'] },
      );
      open.push(c);
      expect((await c.listTools()).map((t) => t.name)).toEqual(['hello']);
      expect(await call(c, 'hello')).toEqual({ isError: false, text: 'hello', dropped: 0 });
      expect(seen.length).toBeGreaterThan(0);
      expect(seen.every((h) => h === 'Bearer zq9-http-key')).toBe(true);
    } finally {
      server.closeAllConnections();
      await new Promise((r) => server.close(r));
    }
  });
});
