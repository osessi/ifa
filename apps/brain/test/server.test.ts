import { PassThrough } from 'node:stream';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { RpcServer } from '../src/rpc/server.js';

const VERSION = '0.1.0';

function setup(opts: { init?: boolean } = {}) {
  const input = new PassThrough();
  const output = new PassThrough();
  const server = new RpcServer(input, output);
  server.register('system.ping', async () => ({ pong: true as const, version: VERSION }));
  if (opts.init) server.markInitialized();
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
  const send = (msg: object) => input.write(JSON.stringify(msg) + '\n');
  const waitFor = async (n: number) => {
    for (let t = 0; t < 200 && received.length < n; t++) await new Promise((r) => setTimeout(r, 5));
    return received;
  };
  return { server, input, send, waitFor, received };
}

const ping = (id: number) => ({ jsonrpc: '2.0', id, method: 'system.ping' });

describe('RpcServer', () => {
  beforeEach(() => {
    vi.spyOn(process.stderr, 'write').mockImplementation(() => true); // expected error logs
  });

  it('ping_responds', async () => {
    const t = setup();
    t.send(ping(1));
    const [r] = await t.waitFor(1);
    expect(r).toEqual({ jsonrpc: '2.0', id: 1, result: { pong: true, version: VERSION } });
  });

  it('unknown_method', async () => {
    const t = setup();
    t.send({ jsonrpc: '2.0', id: 2, method: 'nope.nothing' });
    const [r] = await t.waitFor(1);
    expect(r.id).toBe(2);
    expect(r.error.code).toBe(-32601);
  });

  it('invalid_params', async () => {
    const t = setup({ init: true });
    t.send({ jsonrpc: '2.0', id: 3, method: 'settings.get', params: {} });
    const [r] = await t.waitFor(1);
    expect(r.error.code).toBe(-32602);
  });

  it('garbage_line_does_not_kill_server', async () => {
    const t = setup();
    t.input.write('not json\n');
    t.send(ping(4));
    const r = await t.waitFor(2);
    expect(r[0].error.code).toBe(-32700);
    expect(r[0].id).toBeNull();
    expect(r[1].result.pong).toBe(true);
  });

  it('oversized_message', async () => {
    const t = setup();
    t.input.write('x'.repeat(1_048_576 + 10));
    t.input.write('\n');
    t.send(ping(5));
    const r = await t.waitFor(2);
    expect(r[0].error.code).toBe(-32600);
    expect(r[0].id).toBeNull();
    expect(r[1].id).toBe(5);
  });

  it('oversized_chunk_still_processes_valid_lines_from_same_chunk', async () => {
    const t = setup();
    t.input.write(JSON.stringify(ping(6)) + '\n' + 'x'.repeat(1_048_576 + 10) + '\n');
    const r = await t.waitFor(2);
    expect(r.map((m) => m.id).sort()).toEqual([6, null].sort());
    expect(r.find((m) => m.id === 6).result.pong).toBe(true);
  });

  it('before_init', async () => {
    const t = setup();
    t.send({ jsonrpc: '2.0', id: 7, method: 'settings.get', params: { key: 'a' } });
    const [r] = await t.waitFor(1);
    expect(r.error.code).toBe(-32001);
  });

  it('known_method_without_handler_after_init_is_not_found', async () => {
    const t = setup({ init: true });
    t.send({ jsonrpc: '2.0', id: 8, method: 'settings.get', params: { key: 'a' } });
    const [r] = await t.waitFor(1);
    expect(r.error.code).toBe(-32601);
  });

  it('invalid_envelope', async () => {
    const t = setup();
    t.send({ jsonrpc: '1.0', id: 9, method: 'system.ping' });
    t.input.write('[1,2]\n');
    const r = await t.waitFor(2);
    expect(r[0].error.code).toBe(-32600);
    expect(r[1].error.code).toBe(-32600);
  });

  it('notifications_get_no_response', async () => {
    const t = setup();
    t.send({ jsonrpc: '2.0', method: 'system.ping' });
    t.send({ jsonrpc: '2.0', method: 'nope.nothing' });
    t.send(ping(10));
    const r = await t.waitFor(1);
    await new Promise((res) => setTimeout(res, 30));
    expect(r).toHaveLength(1);
    expect(r[0].id).toBe(10);
  });

  it('handler_exception_becomes_generic_internal_error', async () => {
    const t = setup({ init: true });
    t.server.register('settings.get', async () => {
      throw new Error('secret detail /path/to/db');
    });
    t.send({ jsonrpc: '2.0', id: 11, method: 'settings.get', params: { key: 'a' } });
    const [r] = await t.waitFor(1);
    expect(r.error.code).toBe(-32603);
    expect(JSON.stringify(r)).not.toContain('secret detail');
  });

  it('handler_result_failing_schema_is_internal_error', async () => {
    const t = setup({ init: true });
    t.server.register('settings.set', async () => ({ ok: false }) as any);
    t.send({ jsonrpc: '2.0', id: 12, method: 'settings.set', params: { key: 'a', value: 1 } });
    const [r] = await t.waitFor(1);
    expect(r.error.code).toBe(-32603);
  });

  it('notify_writes_only_notifications_matching_the_protocol_schema', async () => {
    const t = setup();
    expect(t.server.notify('voice.reply', { text: 'bonjour' })).toBe(true);
    expect(t.server.notify('voice.reply', { text: 'x'.repeat(9000) })).toBe(false);
    const r = await t.waitFor(1);
    await new Promise((res) => setTimeout(res, 20));
    expect(r).toEqual([{ jsonrpc: '2.0', method: 'voice.reply', params: { text: 'bonjour' } }]);
  });
});
