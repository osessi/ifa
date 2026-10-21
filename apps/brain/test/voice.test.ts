import { PassThrough } from 'node:stream';
import { join } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { RpcServer } from '../src/rpc/server.js';
import { registerHandlers } from '../src/handlers.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();

function setup() {
  const input = new PassThrough();
  const output = new PassThrough();
  const server = new RpcServer(input, output);
  const ctx = registerHandlers(server, '0.1.0');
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
  const wait = async (pred: () => boolean) => {
    for (let t = 0; t < 400 && !pred(); t++) await new Promise((r) => setTimeout(r, 5));
  };
  const call = async (method: string, params?: object) => {
    const n = ++id;
    input.write(JSON.stringify({ jsonrpc: '2.0', id: n, method, params }) + '\n');
    await wait(() => received.some((r) => r.id === n));
    return received.find((r) => r.id === n);
  };
  /** Sends a notification (no id): the brain never answers it directly. */
  const notify = (method: string, params?: object) =>
    input.write(JSON.stringify({ jsonrpc: '2.0', method, params }) + '\n');
  const init = () => call('brain.init', { dbPath: join(tmp(), 'ifa.db'), dbKeyHex: KEY_A });
  return { call, notify, wait, received, ctx, init };
}

const TEXT = 'quelle heure est-il ?';

describe('voice.utterance', () => {
  beforeEach(() => {
    vi.spyOn(process.stderr, 'write').mockImplementation(() => true);
  });

  it('voice_utterance_audited_without_text', async () => {
    const t = setup();
    await t.init();
    t.notify('voice.utterance', { text: TEXT, lang: 'fr', at: 1_700_000_000_000 });
    // Notifications are handled in order: once `system.ping` is answered, the audit row is written.
    expect((await t.call('system.ping')).result.pong).toBe(true);
    const rows = t.ctx.db!.raw
      .prepare("SELECT actor, action, payload_json FROM audit_log WHERE action = 'voice.utterance'")
      .all() as { actor: string; action: string; payload_json: string }[];
    expect(rows).toHaveLength(1);
    expect(rows[0].actor).toBe('user');
    expect(JSON.parse(rows[0].payload_json)).toEqual({ length: TEXT.length, lang: 'fr', at: 1_700_000_000_000 });
    expect(rows[0].payload_json).not.toContain('heure');
    expect((await t.call('audit.verify')).result).toEqual({ ok: true, brokenAt: null });
  });

  it('unverified_answer_is_audited_and_never_a_command', async () => {
    const t = setup();
    await t.init();
    t.notify('voice.utterance', { text: 'oui', lang: 'fr', at: 1, unverified: true });
    expect((await t.call('system.ping')).result.pong).toBe(true);
    const rows = t.ctx.db!.raw
      .prepare("SELECT action, payload_json FROM audit_log WHERE action IN ('voice.utterance', 'agent.ask')")
      .all() as { action: string; payload_json: string }[];
    expect(rows.map((r) => r.action)).toEqual(['voice.utterance']);
    expect(JSON.parse(rows[0].payload_json)).toEqual({ length: 3, lang: 'fr', at: 1, unverified: true });
    expect(t.received.some((r) => r.method === 'voice.reply')).toBe(false);
  });

  it('voice_utterance_before_init_is_dropped', async () => {
    const t = setup();
    t.notify('voice.utterance', { text: TEXT, lang: 'fr', at: 1 });
    expect((await t.call('system.ping')).result.pong).toBe(true);
    expect(t.received.some((r) => r.method === 'voice.reply')).toBe(false);
  });

  it('voice_utterance_rejects_malformed_params', async () => {
    const t = setup();
    await t.init();
    t.notify('voice.utterance', { text: 42, lang: 'fr', at: 1 });
    t.notify('voice.utterance', { text: 'x'.repeat(5000), lang: 'fr', at: 1 });
    expect((await t.call('system.ping')).result.pong).toBe(true);
    expect(t.received.some((r) => r.method === 'voice.reply')).toBe(false);
  });
});
