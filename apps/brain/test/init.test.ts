import { PassThrough } from 'node:stream';
import { join } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { RpcServer } from '../src/rpc/server.js';
import { registerHandlers } from '../src/handlers.js';
import { openDatabase } from '../src/db/open.js';
import { KEY_A, KEY_B, useTempDir } from './helpers.js';

const tmp = useTempDir();

function setup(deps?: Parameters<typeof registerHandlers>[2]) {
  const input = new PassThrough();
  const output = new PassThrough();
  const server = new RpcServer(input, output);
  const ctx = registerHandlers(server, '0.1.0', deps);
  server.start();
  const received: any[] = [];
  let buf = '';
  output.setEncoding('utf8');
  output.on('data', (d: string) => {
    buf += d;
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      received.push(JSON.parse(buf.slice(0, i)));
      buf = buf.slice(i + 1);
    }
  });
  let id = 0;
  const call = async (method: string, params?: object) => {
    const n = ++id;
    input.write(JSON.stringify({ jsonrpc: '2.0', id: n, method, params }) + '\n');
    for (let t = 0; t < 400 && !received.some((r) => r.id === n); t++)
      await new Promise((r) => setTimeout(r, 5));
    return received.find((r) => r.id === n);
  };
  return { call, ctx, server, received };
}

let stderr: string[] = [];

describe('brain.init and handlers', () => {
  beforeEach(() => {
    stderr = [];
    vi.spyOn(process.stderr, 'write').mockImplementation((c: unknown) => {
      stderr.push(String(c));
      return true;
    });
  });

  it('wrong_key_returns_db_locked_and_server_stays_alive', async () => {
    const dbPath = join(tmp(), 'ifa.db');
    openDatabase(dbPath, KEY_A).close();
    const t = setup();
    const r = await t.call('brain.init', { dbPath, dbKeyHex: KEY_B });
    expect(r.error.code).toBe(-32002);
    const logged = stderr.join('');
    expect(logged).not.toContain(KEY_A);
    expect(logged).not.toContain(KEY_B);
    expect((await t.call('system.ping')).result.pong).toBe(true);
    expect((await t.call('settings.get', { key: 'x' })).error.code).toBe(-32001); // still uninitialized
    expect((await t.call('brain.init', { dbPath, dbKeyHex: KEY_A })).result).toEqual({ ok: true });
  });

  it('init_then_settings_and_audit', async () => {
    const dbPath = join(tmp(), 'sub', 'ifa.db');
    const t = setup();
    expect((await t.call('brain.init', { dbPath, dbKeyHex: KEY_A })).result).toEqual({ ok: true });
    expect((await t.call('settings.get', { key: 'nope' })).result).toEqual({ value: null });
    expect((await t.call('settings.set', { key: 'k', value: { a: [1] } })).result).toEqual({ ok: true });
    expect((await t.call('settings.get', { key: 'k' })).result).toEqual({ value: { a: [1] } });
    expect((await t.call('audit.verify')).result).toEqual({ ok: true, brokenAt: null });
  });

  it('second_init_requires_same_path_and_key', async () => {
    const dir = tmp();
    const dbPath = join(dir, 'ifa.db');
    const t = setup();
    await t.call('brain.init', { dbPath, dbKeyHex: KEY_A });
    expect((await t.call('brain.init', { dbPath, dbKeyHex: KEY_A })).result).toEqual({ ok: true });
    const k = await t.call('brain.init', { dbPath, dbKeyHex: KEY_B });
    expect(k.error.code).toBe(-32603);
    const r = await t.call('brain.init', { dbPath: join(dir, 'other.db'), dbKeyHex: KEY_A });
    expect(r.error.code).toBe(-32603);
  });

  it('local_library_handlers', async () => {
    const dir = tmp();
    const seen: string[] = [];
    const fetch = (async (input: string | URL | Request) => {
      seen.push(String(input));
      return new Response('absent', { status: 404 });
    }) as typeof globalThis.fetch;
    const t = setup({ fetch, statfs: async () => ({ bavail: 10n ** 12n, bsize: 1n }) });
    const hardware = {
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
    expect((await t.call('models.local.library')).error.code).toBe(-32001);
    await t.call('brain.init', { dbPath: join(dir, 'ifa.db'), dbKeyHex: KEY_A, modelsDir: join(dir, 'models'), hardware });
    const library = (await t.call('models.local.library')).result;
    expect(library).toMatchObject({ tier: 'cpu-s', detectedTier: 'cpu-s', freeBytes: 10 ** 12 });
    expect(library.models[0]).toMatchObject({ recommended: true, installed: false, download: null, source: 'recommended' });
    // Aucun téléchargement sans demande.
    expect(seen).toEqual([]);
    const bad = await t.call('models.local.download', { url: 'https://evil.test/a/b/resolve/main/x.gguf' });
    expect(bad.error).toMatchObject({ code: -32040, message: 'invalid_ref' });
    const started = await t.call('models.local.download', { id: library.models[0].id });
    expect(started.result).toEqual({ id: library.models[0].id });
    for (let i = 0; i < 200 && !t.received.some((m) => m.method === 'models.local.progress' && m.params.state === 'error'); i++) {
      await new Promise((r) => setTimeout(r, 5));
    }
    expect(t.received.filter((m) => m.method === 'models.local.progress').at(-1).params).toMatchObject({
      id: library.models[0].id,
      state: 'error',
      error: 'not_found',
    });
    expect(seen[0]).toMatch(/^https:\/\/huggingface\.co\/.+\/resolve\/[0-9a-f]{40}\/.+\.gguf$/);
    expect((await t.call('models.local.cancel', { id: 'nope' })).result).toEqual({ ok: false });
    expect((await t.call('models.local.delete', { id: 'nope' })).result).toEqual({ ok: false });
  });
});
