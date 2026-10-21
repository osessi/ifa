import { PassThrough } from 'node:stream';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { RemoteError, RpcServer } from '../src/rpc/server.js';

const HARDWARE = {
  os: 'macos',
  arch: 'x86_64',
  appleSilicon: false,
  ramGb: 16,
  physicalCores: 4,
  gpu: 'none',
  vramGb: null,
  onBattery: false,
  cpuBrand: 'test',
} as const;

function setup() {
  const input = new PassThrough();
  const output = new PassThrough();
  const server = new RpcServer(input, output);
  server.markInitialized();
  server.start();
  const written: any[] = [];
  let buf = '';
  output.setEncoding('utf8');
  output.on('data', (d: string) => {
    buf += d;
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      written.push(JSON.parse(buf.slice(0, i)));
      buf = buf.slice(i + 1);
    }
  });
  const send = (msg: object) => input.write(JSON.stringify(msg) + '\n');
  const flush = () => new Promise((r) => setImmediate(r));
  return { server, send, written, flush };
}

describe('RpcServer bidirectional', () => {
  afterEach(() => vi.useRealTimers());

  it('request_resolves_core_response', async () => {
    const t = setup();
    const p = t.server.request('hardware.probe', undefined);
    await t.flush();
    expect(t.written[0]).toMatchObject({ id: 'b1', method: 'hardware.probe' });
    t.send({ jsonrpc: '2.0', id: 'b1', result: HARDWARE });
    await expect(p).resolves.toEqual(HARDWARE);
  });

  it('request_times_out', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const t = setup();
    const p = t.server.request('hardware.probe', undefined);
    const assertion = expect(p).rejects.toMatchObject({ name: 'RemoteError', code: -32000 });
    await vi.advanceTimersByTimeAsync(9_999);
    await vi.advanceTimersByTimeAsync(2);
    await assertion;
  });

  it('response_not_blocked_by_queue', async () => {
    const t = setup();
    t.server.register('agent.cancel', async () => {
      const probe = await t.server.request('hardware.probe', undefined);
      expect(probe.cpuBrand).toBe('test');
      return { ok: true as const };
    });
    t.send({ jsonrpc: '2.0', id: 1, method: 'agent.cancel', params: { turnId: 'x' } });
    for (let i = 0; i < 100 && t.written.length < 1; i++) await new Promise((r) => setTimeout(r, 5));
    expect(t.written[0]).toMatchObject({ id: 'b1', method: 'hardware.probe' });
    t.send({ jsonrpc: '2.0', id: 'b1', result: HARDWARE });
    for (let i = 0; i < 100 && t.written.length < 2; i++) await new Promise((r) => setTimeout(r, 5));
    expect(t.written[1]).toEqual({ jsonrpc: '2.0', id: 1, result: { ok: true } });
  }, 1000);

  it('remote_error_maps_code', async () => {
    const t = setup();
    const p = t.server.request('hardware.probe', undefined);
    await t.flush();
    t.send({ jsonrpc: '2.0', id: 'b1', error: { code: -32601, message: 'Method not found' } });
    const err = await p.catch((e) => e);
    expect(err).toBeInstanceOf(RemoteError);
    expect(err.code).toBe(-32601);
    expect(err.data).toBeUndefined();
  });

  it('remote_error_keeps_data', async () => {
    const t = setup();
    const p = t.server.request('screen.permissions', undefined);
    await t.flush();
    t.send({
      jsonrpc: '2.0',
      id: 'b1',
      error: { code: -32030, message: 'autorisation manquante', data: { permission: 'accessibility' } },
    });
    const err = await p.catch((e) => e);
    expect(err).toBeInstanceOf(RemoteError);
    expect(err.code).toBe(-32030);
    expect(err.data).toEqual({ permission: 'accessibility' });
  });

  it('typed_notification_reaches_handler', async () => {
    const t = setup();
    const seen: string[] = [];
    t.server.onNotification('secrets.changed', (p) => {
      seen.push(p.name);
    });
    t.send({ jsonrpc: '2.0', method: 'secrets.changed', params: { name: 'k' } });
    t.send({ jsonrpc: '2.0', method: 'secrets.changed', params: {} });
    await t.flush();
    await t.flush();
    expect(seen).toEqual(['k']);
    expect(t.written).toHaveLength(0);
  });
  it('request_bad_params_rejects_without_throwing', async () => {
    const t = setup();
    let p: Promise<unknown> | undefined;
    expect(() => {
      p = t.server.request('secrets.get', {} as never);
    }).not.toThrow();
    await expect(p).rejects.toBeDefined();
    expect(t.written).toHaveLength(0);
  });

  it('request_write_failure_cleans_pending', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const input = new PassThrough();
    const output = new PassThrough();
    const server = new RpcServer(input, output);
    server.start();
    vi.spyOn(output, 'write').mockImplementation(() => {
      throw new Error('boom');
    });
    await expect(server.request('hardware.probe', undefined)).rejects.toThrow('boom');
    expect(vi.getTimerCount()).toBe(0);
    expect((server as unknown as { pendingRequests: Map<string, unknown> }).pendingRequests.size).toBe(0);
  });

  it('input_end_rejects_pending_requests', async () => {
    const input = new PassThrough();
    const output = new PassThrough();
    const server = new RpcServer(input, output);
    server.start();
    const p = server.request('hardware.probe', undefined);
    const assertion = expect(p).rejects.toBeInstanceOf(RemoteError);
    input.end();
    await assertion;
  });
});
