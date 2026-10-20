import { closeSync, mkdirSync, openSync, ftruncateSync } from 'node:fs';
import { join } from 'node:path';
import { PassThrough } from 'node:stream';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AgentEventMessage } from '@ifa/protocol';
import { registerHandlers, type BrainContext, type HandlerDeps } from '../src/handlers.js';
import { applyPreset } from '../src/models/roles.js';
import type { CloudModelConfig } from '../src/models/cloud.js';
import type { ModelClient } from '../src/models/types.js';
import { RpcServer } from '../src/rpc/server.js';
import { LOCAL_MODELS } from '../src/models/local/tiers.js';
import { FakeModel, callTools, say, type FakeStep } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();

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

const ECO = applyPreset('economique');
const PREMIUM = applyPreset('premium');
const KEYS: Record<string, string> = {
  'provider.deepseek.api_key': 'cle-test-deepseek',
  'provider.anthropic.api_key': 'cle-test-anthropic',
};

type CoreFn = (params: Record<string, unknown>) => unknown;

interface Brain {
  server: RpcServer;
  ctx: BrainContext;
  input: PassThrough;
  /** Tout ce que le cerveau a écrit, dans l'ordre. */
  written: Record<string, any>[];
  events: AgentEventMessage[];
  coreCalls: { method: string; params: Record<string, unknown> }[];
  created: Omit<CloudModelConfig, 'apiKey'>[];
  call(method: string, params?: object): Promise<any>;
  init(dbPath: string): Promise<any>;
}

const opened: Brain[] = [];
afterEach(async () => {
  vi.useRealTimers();
  for (const b of opened.splice(0)) {
    await b.ctx.agent?.close();
    b.ctx.db?.close();
  }
});

const tick = () => new Promise<void>((r) => setImmediate(r));
async function until(pred: () => boolean, label = 'condition'): Promise<void> {
  for (let i = 0; i < 2_000; i++) {
    if (pred()) return;
    await tick();
  }
  throw new Error(`attente dépassée : ${label}`);
}

/** Cerveau réel sur des flux en mémoire, faux cœur qui répond aux requêtes du cerveau. */
function brain(
  opts: {
    cloud?: Record<string, FakeModel>;
    core?: Record<string, CoreFn>;
    onConfirm?: (ev: any, b: Brain) => void;
    home?: string;
    createLocal?: NonNullable<HandlerDeps['agent']>['createLocal'];
  } = {},
): Brain {
  const input = new PassThrough();
  const output = new PassThrough();
  const server = new RpcServer(input, output);
  const created: Omit<CloudModelConfig, 'apiKey'>[] = [];
  const home = opts.home ?? join(tmp(), 'home');
  const deps: HandlerDeps = {
    agent: {
      createCloud: (cfg): ModelClient => {
        const { apiKey: _key, ...rest } = cfg;
        created.push(rest);
        const model = opts.cloud?.[`${cfg.provider}/${cfg.modelId}`];
        if (!model) throw new Error(`aucun faux modèle pour ${cfg.provider}/${cfg.modelId}`);
        return model;
      },
      fetch: (async () => {
        throw new Error('réseau interdit en test');
      }) as typeof fetch,
      home,
      timeZone: 'Africa/Porto-Novo',
      ...(opts.createLocal ? { createLocal: opts.createLocal } : {}),
    },
  };
  const ctx = registerHandlers(server, '0.1.0', deps);
  server.start();

  const core: Record<string, CoreFn> = {
    'secrets.get': (p) => ({ value: KEYS[String(p.name)] ?? null }),
    'system.open': () => ({ ok: true, revealed: false }),
    'system.trash': (p) => ({ trashedPath: `/corbeille/${String(p.path).split('/').pop()}`, undoToken: 'jeton-annulation' }),
    'system.move': () => ({ ok: true }),
    'hardware.probe': () => HARDWARE,
    ...opts.core,
  };
  const pending = new Map<number, (msg: any) => void>();
  let b: Brain;
  const written: Record<string, any>[] = [];
  const events: AgentEventMessage[] = [];
  const coreCalls: { method: string; params: Record<string, unknown> }[] = [];
  let buf = '';
  output.setEncoding('utf8');
  output.on('data', (d: string) => {
    buf += d;
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      const msg = JSON.parse(buf.slice(0, i));
      buf = buf.slice(i + 1);
      written.push(msg);
      if (msg.method === 'agent.event') {
        events.push(msg.params);
        if (msg.params.kind === 'confirm') opts.onConfirm?.(msg.params, b);
      } else if (typeof msg.method === 'string' && typeof msg.id === 'string') {
        coreCalls.push({ method: msg.method, params: msg.params ?? {} });
        const fn = core[msg.method];
        const reqId = msg.id;
        if (!fn) {
          input.write(JSON.stringify({ jsonrpc: '2.0', id: reqId, error: { code: -32601, message: 'Method not found' } }) + '\n');
        } else {
          const result = fn(msg.params ?? {});
          const send = (r: unknown) => input.write(JSON.stringify({ jsonrpc: '2.0', id: reqId, result: r }) + '\n');
          if (result instanceof Promise) void result.then(send);
          else send(result);
        }
      } else if (typeof msg.id === 'number') {
        pending.get(msg.id)?.(msg);
        pending.delete(msg.id);
      }
    }
  });
  let id = 0;
  const call = (method: string, params?: object) =>
    new Promise<any>((resolve) => {
      const n = ++id;
      pending.set(n, resolve);
      input.write(JSON.stringify({ jsonrpc: '2.0', id: n, method, params }) + '\n');
    });
  b = {
    server,
    ctx,
    input,
    written,
    events,
    coreCalls,
    created,
    call,
    init: (dbPath) => call('brain.init', { dbPath, dbKeyHex: KEY_A, hardware: HARDWARE }),
  };
  opened.push(b);
  return b;
}

const DEEPSEEK = `deepseek/${ECO.general!.model}`;
const ANTHROPIC = `anthropic/${PREMIUM.general!.model}`;

async function ready(b: Brain, roles = ECO): Promise<void> {
  expect((await b.init(join(tmp(), 'ifa.db'))).result).toEqual({ ok: true });
  expect((await b.call('settings.set', { key: 'models.roles', value: roles })).result).toEqual({ ok: true });
}

const ofTurn = (b: Brain, turnId: string) => b.events.filter((e) => e.turnId === turnId);
const label = (e: AgentEventMessage) =>
  e.kind === 'state' ? `state ${e.state}` : e.kind === 'tool' ? `tool ${e.tool} ${e.status}` : e.kind;
const finished = (b: Brain, turnId: string) => () => ofTurn(b, turnId).some((e) => e.kind === 'done' || e.kind === 'error');

/** Vrai si `sub` apparaît dans `list`, dans l'ordre. */
const inOrder = (list: string[], sub: string[]) => {
  let i = 0;
  for (const x of list) if (x === sub[i]) i++;
  return i === sub.length;
};

describe('agent RPC', () => {
  it('ask_returns_turn_id_then_events', async () => {
    const cloud = new FakeModel([callTools({ name: 'time_now', args: {} }), say('Il est 10 h.')]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const before = b.written.length;
    const res = await b.call('agent.ask', { text: 'quelle heure est-il ?', trigger: 'text' });
    const { turnId } = res.result;
    expect(typeof turnId).toBe('string');
    // La réponse part avant tout événement du tour.
    const firstEvent = b.written.findIndex((m, i) => i >= before && m.method === 'agent.event');
    const response = b.written.findIndex((m, i) => i >= before && m.id === res.id);
    expect(firstEvent === -1 || response < firstEvent).toBe(true);
    await until(finished(b, turnId), 'fin du tour');
    const labels = ofTurn(b, turnId).map(label);
    expect(inOrder(labels, ['state routing', 'route', 'state thinking', 'tool time_now ok', 'text', 'done'])).toBe(true);
    expect(labels.at(-1)).toBe('done');
    const done = ofTurn(b, turnId).at(-1)!;
    expect(done).toMatchObject({ kind: 'done', text: 'Il est 10 h.', show: true, speak: true });
    expect(typeof (done as { conversationId: string }).conversationId).toBe('string');
  });

  it('confirm_round_trip', async () => {
    const home = join(tmp(), 'home');
    const path = `${home}/Documents/rapport.pdf`;
    const cloud = new FakeModel([callTools({ name: 'files_open', args: { path } }), say('C’est ouvert.')]);
    const b = brain({
      home,
      cloud: { [DEEPSEEK]: cloud },
      onConfirm: (ev, br) => void br.call('agent.confirm', { requestId: ev.requestId, approved: true }),
    });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'ouvre le rapport', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    const events = ofTurn(b, turnId);
    const confirm = events.find((e) => e.kind === 'confirm')!;
    expect(confirm).toMatchObject({ tool: 'files_open' });
    expect(events).toContainEqual(expect.objectContaining({ kind: 'confirm_closed', requestId: (confirm as any).requestId, outcome: 'approved' }));
    expect(b.coreCalls.filter((c) => c.method === 'system.open')).toEqual([
      { method: 'system.open', params: { target: { kind: 'path', path } } },
    ]);
    expect(events.at(-1)).toMatchObject({ kind: 'done', text: 'C’est ouvert.' });
    // Une demande déjà close : faux.
    expect((await b.call('agent.confirm', { requestId: (confirm as any).requestId, approved: true })).result).toEqual({ ok: false });
  });

  it('unanswered_confirmation_refused_after_60s', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
    const home = join(tmp(), 'home');
    const path = `${home}/Documents/rapport.pdf`;
    const cloud = new FakeModel([callTools({ name: 'files_open', args: { path } }), say('Je ne l’ai pas ouvert.')]);
    const b = brain({ home, cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'ouvre le rapport', trigger: 'text' })).result;
    await until(() => ofTurn(b, turnId).some((e) => e.kind === 'confirm'), 'demande de confirmation');
    await vi.advanceTimersByTimeAsync(59_000);
    expect(ofTurn(b, turnId).some((e) => e.kind === 'confirm_closed')).toBe(false);
    await vi.advanceTimersByTimeAsync(1_000);
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId)).toContainEqual(expect.objectContaining({ kind: 'confirm_closed', outcome: 'timeout' }));
    expect(b.coreCalls.some((c) => c.method === 'system.open')).toBe(false);
  });

  it('restart_does_not_replay_pending_action', async () => {
    const home = join(tmp(), 'home');
    const dbPath = join(tmp(), 'ifa.db');
    const path = `${home}/Documents/vieux.txt`;
    const first = brain({ home, cloud: { [DEEPSEEK]: new FakeModel([callTools({ name: 'files_trash', args: { path } })]) } });
    expect((await first.init(dbPath)).result).toEqual({ ok: true });
    await first.call('settings.set', { key: 'models.roles', value: ECO });
    const { turnId } = (await first.call('agent.ask', { text: 'jette vieux.txt', trigger: 'text' })).result;
    await until(() => ofTurn(first, turnId).some((e) => e.kind === 'confirm'), 'demande de confirmation');

    // Le cerveau « relancé » sur la même base : rien n'est rejoué.
    const second = brain({ home, cloud: { [DEEPSEEK]: new FakeModel() } });
    expect((await second.init(dbPath)).result).toEqual({ ok: true });
    for (let i = 0; i < 50; i++) await tick();
    expect(second.coreCalls.filter((c) => c.method.startsWith('system.'))).toEqual([]);
    expect(second.events).toEqual([]);
    expect(first.coreCalls.some((c) => c.method === 'system.trash')).toBe(false);
  });

  it('new_ask_cancels_previous', async () => {
    const cloud = new FakeModel([() => new Promise(() => {}), say('Deuxième.')]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const first = (await b.call('agent.ask', { text: 'raconte une longue histoire', trigger: 'text' })).result.turnId;
    await until(() => ofTurn(b, first).some((e) => e.kind === 'state' && e.state === 'thinking'), 'premier tour en cours');
    const second = (await b.call('agent.ask', { text: 'non, quelle heure ?', trigger: 'voice' })).result.turnId;
    expect(second).not.toBe(first);
    await until(finished(b, second), 'fin du second tour');
    expect(ofTurn(b, first).at(-1)).toMatchObject({ kind: 'error', code: 'cancelled' });
    expect(ofTurn(b, first).some((e) => e.kind === 'done')).toBe(false);
    expect(ofTurn(b, second).at(-1)).toMatchObject({ kind: 'done', text: 'Deuxième.' });
    // Un seul tour à la fois : le second n'annonce que `state routing` avant la fin du premier.
    const firstEnd = b.events.lastIndexOf(ofTurn(b, first).at(-1)!);
    const secondRoute = b.events.findIndex((e) => e.turnId === second && e.kind === 'route');
    expect(firstEnd).toBeLessThan(secondRoute);
    expect(ofTurn(b, second).filter((e) => e.kind === 'state' && e.state === 'routing')).toHaveLength(1);
  });

  it('turns_run_one_at_a_time', async () => {
    // Premier tour bloqué dans un outil (réponse du cœur retardée, non annulable) : le second
    // attend sa fin (messages enregistrés) avant de commencer.
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    const cloud = new FakeModel([callTools({ name: 'files_search', args: { query: 'rapport' } }), say('Second.')]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud }, core: { 'system.search': () => held.then(() => ({ items: [] })) } });
    await ready(b);
    const first = (await b.call('agent.ask', { text: 'cherche le rapport', trigger: 'text' })).result.turnId;
    await until(() => b.coreCalls.some((c) => c.method === 'system.search'), 'outil en cours');
    const second = (await b.call('agent.ask', { text: 'laisse tomber', trigger: 'text' })).result.turnId;
    for (let i = 0; i < 50; i++) await tick();
    // En attente : seulement `state routing`, annoncé dès la demande.
    expect(ofTurn(b, second).map(label)).toEqual(['state routing']);
    release();
    await until(finished(b, second), 'fin du second tour');
    expect(ofTurn(b, first).at(-1)).toMatchObject({ kind: 'error', code: 'cancelled' });
    expect(ofTurn(b, second).at(-1)).toMatchObject({ kind: 'done', text: 'Second.' });
    // Le second tour a repris l'historique enregistré du premier (même conversation).
    const messages = cloud.requests[1]!.messages;
    expect(messages.filter((m) => m.role === 'user')).toHaveLength(2);
  });

  it('cancel_stops_the_turn', async () => {
    const cloud = new FakeModel([() => new Promise(() => {})]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'raconte', trigger: 'text' })).result;
    await until(() => ofTurn(b, turnId).some((e) => e.kind === 'state' && e.state === 'thinking'), 'tour en cours');
    expect((await b.call('agent.cancel', { turnId })).result).toEqual({ ok: true });
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'error', code: 'cancelled' });
  });

  it('ask_audited_without_text', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Bonjour.')]) } });
    await ready(b);
    const text = 'mon secret très personnel';
    const { turnId } = (await b.call('agent.ask', { text, trigger: 'shortcut' })).result;
    await until(finished(b, turnId), 'fin du tour');
    const rows = b.ctx.db!.raw.prepare("SELECT actor, payload_json FROM audit_log WHERE action = 'agent.ask'").all() as {
      actor: string;
      payload_json: string;
    }[];
    expect(rows).toHaveLength(1);
    expect(rows[0]!.actor).toBe('user');
    expect(JSON.parse(rows[0]!.payload_json)).toEqual({ turnId, trigger: 'shortcut', length: text.length });
    const all = b.ctx.db!.raw.prepare('SELECT payload_json FROM audit_log').all() as { payload_json: string }[];
    expect(all.some((r) => r.payload_json.includes('secret'))).toBe(false);
    expect((await b.call('audit.verify')).result).toEqual({ ok: true, brokenAt: null });
  });

  it('done_carries_reply_channels', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Un.'), say('Deux.')]) } });
    await ready(b);
    await b.call('settings.set', { key: 'agent.reply_text', value: false });
    const t1 = (await b.call('agent.ask', { text: 'un', trigger: 'text' })).result.turnId;
    await until(finished(b, t1), 'fin du tour');
    expect(ofTurn(b, t1).at(-1)).toMatchObject({ kind: 'done', show: false, speak: true });
    await b.call('settings.set', { key: 'agent.reply_text', value: true });
    await b.call('settings.set', { key: 'agent.reply_voice', value: false });
    const t2 = (await b.call('agent.ask', { text: 'deux', trigger: 'text' })).result.turnId;
    await until(finished(b, t2), 'fin du tour');
    expect(ofTurn(b, t2).at(-1)).toMatchObject({ kind: 'done', show: true, speak: false });
  });

  it('done_listener_receives_turn', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Voilà.')]) } });
    await ready(b);
    const seen: [string, string, string][] = [];
    b.ctx.agent!.onDone((turnId, text, trigger) => seen.push([turnId, text, trigger]));
    const { turnId } = (await b.call('agent.ask', { text: 'vas-y', trigger: 'voice' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(seen).toEqual([[turnId, 'Voilà.', 'voice']]);
  });

  it('roles_change_rebuilds_clients', async () => {
    const deepseek = new FakeModel([say('DeepSeek.')]);
    const anthropic = new FakeModel([say('Claude.')]);
    const b = brain({ cloud: { [DEEPSEEK]: deepseek, [ANTHROPIC]: anthropic } });
    await ready(b);
    const t1 = (await b.call('agent.ask', { text: 'un', trigger: 'text' })).result.turnId;
    await until(finished(b, t1), 'fin du tour');
    expect(ofTurn(b, t1).at(-1)).toMatchObject({ kind: 'done', text: 'DeepSeek.' });
    await b.call('settings.set', { key: 'models.roles', value: PREMIUM });
    const t2 = (await b.call('agent.ask', { text: 'deux', trigger: 'text' })).result.turnId;
    await until(finished(b, t2), 'fin du tour');
    expect(ofTurn(b, t2).at(-1)).toMatchObject({ kind: 'done', text: 'Claude.' });
    expect(ofTurn(b, t2).find((e) => e.kind === 'route')).toMatchObject({ role: 'general' });
    expect(b.created.map((c) => c.provider)).toEqual(['deepseek', 'anthropic']);
  });

  it('secrets_changed_refetches_key', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Un.'), say('Deux.')]) } });
    await ready(b);
    const t1 = (await b.call('agent.ask', { text: 'un', trigger: 'text' })).result.turnId;
    await until(finished(b, t1), 'fin du tour');
    const asked = () => b.coreCalls.filter((c) => c.method === 'secrets.get' && c.params.name === 'provider.deepseek.api_key').length;
    const before = asked();
    b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'secrets.changed', params: { name: 'provider.deepseek.api_key' } }) + '\n');
    const t2 = (await b.call('agent.ask', { text: 'deux', trigger: 'text' })).result.turnId;
    await until(finished(b, t2), 'fin du tour');
    expect(asked()).toBeGreaterThan(before);
    expect(ofTurn(b, t2).at(-1)).toMatchObject({ kind: 'done', text: 'Deux.' });
  });

  it('turn_failure_becomes_error_event', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('jamais')]) } });
    await ready(b);
    // Base en échec à l'ouverture de la conversation : `runTurn` rejette avant sa boucle.
    const raw = b.ctx.db!.raw;
    const prepare = raw.prepare.bind(raw);
    const spy = vi.spyOn(raw, 'prepare').mockImplementation(((sql: string) => {
      if (sql.includes('FROM conversations')) throw new Error('disque plein');
      return prepare(sql);
    }) as typeof raw.prepare);
    const logged: string[] = [];
    const stderr = vi.spyOn(process.stderr, 'write').mockImplementation((c: unknown) => {
      logged.push(String(c));
      return true;
    });
    const { turnId } = (await b.call('agent.ask', { text: 'salut', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    spy.mockRestore();
    stderr.mockRestore();
    // Jamais le message de l'erreur : seulement son type.
    expect(logged.join('')).not.toContain('disque plein');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'error', code: 'internal' });
  });

  it('undo_after_trash', async () => {
    const home = join(tmp(), 'home');
    const path = `${home}/Documents/vieux.txt`;
    const cloud = new FakeModel([callTools({ name: 'files_trash', args: { path } }), say('C’est à la corbeille.')]);
    const b = brain({
      home,
      cloud: { [DEEPSEEK]: cloud },
      // Le cœur émet le jeton au clic et le joint à `agent.confirm`.
      onConfirm: (ev, br) => void br.call('agent.confirm', { requestId: ev.requestId, approved: true, approval: 'jeton-clic' }),
    });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'jette vieux.txt', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(b.coreCalls.find((c) => c.method === 'system.trash')).toEqual({ method: 'system.trash', params: { path, approval: 'jeton-clic' } });
    const ok = ofTurn(b, turnId).find((e) => e.kind === 'tool' && e.status === 'ok') as Extract<AgentEventMessage, { kind: 'tool' }>;
    expect(ok.undoable).toBe(true);
    expect((await b.call('agent.undo', { callId: ok.callId })).result).toEqual({ ok: true });
    expect(b.coreCalls.at(-1)).toEqual({
      method: 'system.move',
      params: { from: '/corbeille/vieux.txt', to: path, approval: 'jeton-annulation' },
    });
    expect((await b.call('agent.undo', { callId: ok.callId })).result).toEqual({ ok: false });
    expect((await b.call('agent.undo', { callId: 'inconnu' })).result).toEqual({ ok: false });
  });

  it('protected_action_without_core_token_is_refused', async () => {
    const home = join(tmp(), 'home');
    const path = `${home}/Documents/vieux.txt`;
    const cloud = new FakeModel([callTools({ name: 'files_trash', args: { path } }), say('Rien fait.')]);
    const b = brain({
      home,
      cloud: { [DEEPSEEK]: cloud },
      // Approbation sans jeton du cœur : jamais exécutée.
      onConfirm: (ev, br) => void br.call('agent.confirm', { requestId: ev.requestId, approved: true }),
    });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'jette vieux.txt', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(b.coreCalls.some((c) => c.method === 'system.trash')).toBe(false);
    expect(ofTurn(b, turnId).find((e) => e.kind === 'tool')).toMatchObject({ tool: 'files_trash', status: 'refused' });
  });

  it('models_status_catalog_and_usage', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Bonjour.')]) } });
    await ready(b);
    const status = (await b.call('models.status')).result;
    expect(status.local).toMatchObject({ tier: 'cpu-s', detectedTier: 'cpu-s', residency: 'resident', state: 'absent', modelId: null });
    expect(status.roles.general).toMatchObject({
      configured: true,
      provider: 'deepseek',
      model: ECO.general!.model,
      keyPresent: true,
      online: true,
      effectiveRole: 'general',
    });
    // Clé DashScope absente : rôle configuré mais inutilisable, sans repli image.
    expect(status.roles.vision).toMatchObject({ configured: true, provider: 'dashscope', keyPresent: false, effectiveRole: null });
    expect(status.preset).toBeNull();

    const catalog = (await b.call('models.catalog')).result;
    expect(catalog.entries.some((e: { id: string }) => e.id === ECO.general!.model)).toBe(true);
    expect(catalog.presets.economique).toEqual(ECO);
    expect(catalog.presets.local).toEqual({ general: null, complex: null, vision: null });

    const { turnId } = (await b.call('agent.ask', { text: 'salut', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    const usage = (await b.call('usage.summary', { days: 7 })).result;
    expect(usage.rows).toEqual([expect.objectContaining({ provider: 'deepseek', inputTokens: 10, outputTokens: 5 })]);
  });

  it('no_model_error_without_roles', async () => {
    const b = brain();
    expect((await b.init(join(tmp(), 'ifa.db'))).result).toEqual({ ok: true });
    const { turnId } = (await b.call('agent.ask', { text: 'salut', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'error', code: 'no_model' });
  });

  it('local_model_built_per_tier_and_loaded_at_startup', async () => {
    const built: { opts: any; model: FakeModel & { loads: number; unloads: number } }[] = [];
    const b = brain({
      createLocal: (o) => {
        const model = Object.assign(new FakeModel([say('Réponse locale.')], { kind: 'local', modelId: o.model.id }), {
          loads: 0,
          unloads: 0,
        });
        Object.assign(model, {
          load: async () => void model.loads++,
          unload: async () => void model.unloads++,
        });
        built.push({ opts: o, model });
        return model;
      },
    });
    const modelsDir = join(tmp(), 'models');
    expect((await b.call('brain.init', { dbPath: join(tmp(), 'ifa.db'), dbKeyHex: KEY_A, hardware: HARDWARE, modelsDir })).result).toEqual({
      ok: true,
    });
    await until(() => built.length === 1 && built[0]!.model.loads === 1, 'modèle local chargé');
    // 16 Go sur secteur : profil réactif, palier processeur, résident.
    expect(built[0]!.opts).toMatchObject({ tier: 'cpu-s', residency: 'resident', enabled: true, modelsDir });
    const status = (await b.call('models.status')).result;
    expect(status.local).toMatchObject({ tier: 'cpu-s', state: 'ready', modelId: built[0]!.opts.model.id });

    // Sans rôle en ligne : le modèle local répond.
    const { turnId } = (await b.call('agent.ask', { text: 'quelle heure ?', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).find((e) => e.kind === 'route')).toMatchObject({ role: 'local_simple', reason: 'no_cloud' });
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'done', text: 'Réponse locale.' });

    // Un réglage du modèle local le reconstruit (l'ancien est déchargé), sans redémarrer le cerveau.
    await b.call('settings.set', { key: 'models.local.enabled', value: false });
    await until(() => built.length === 2, 'modèle local reconstruit');
    expect(built[1]!.opts.enabled).toBe(false);
    await until(() => built[0]!.model.unloads === 1, 'ancien modèle déchargé');
    // Réglage sans effet sur le modèle : gardé tel quel.
    await b.call('settings.set', { key: 'models.local.suggested_tier', value: 'cpu-m' });
    for (let i = 0; i < 20; i++) await tick();
    expect(built).toHaveLength(2);
  });

  it('cancel_during_app_resolution_frees_the_next_turn', async () => {
    // Résolution d'application jamais rendue par le cœur (comme une invite Touch ID ouverte) :
    // l'annulation refuse tout de suite, le tour suivant n'attend pas.
    const cloud = new FakeModel([callTools({ name: 'apps_open', args: { name: 'Notes' } }), say('Ensuite.')]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud }, core: { 'apps.resolve': () => new Promise(() => {}) } });
    await ready(b);
    const first = (await b.call('agent.ask', { text: 'ouvre Notes', trigger: 'text' })).result.turnId;
    await until(() => b.coreCalls.some((c) => c.method === 'apps.resolve'), 'résolution en cours');
    const second = (await b.call('agent.ask', { text: 'non, laisse', trigger: 'text' })).result.turnId;
    await until(finished(b, second), 'fin du second tour');
    expect(ofTurn(b, first).at(-1)).toMatchObject({ kind: 'error', code: 'cancelled' });
    expect(ofTurn(b, first).find((e) => e.kind === 'tool')).toMatchObject({ tool: 'apps_open', status: 'refused' });
    expect(b.events.some((e) => e.kind === 'confirm')).toBe(false);
    expect(b.coreCalls.some((c) => c.method === 'system.open')).toBe(false);
    expect(ofTurn(b, second).at(-1)).toMatchObject({ kind: 'done', text: 'Ensuite.' });
  });

  it('ask_after_close_is_refused', async () => {
    const b = brain();
    await ready(b);
    await b.ctx.agent!.close();
    const r = await b.call('agent.ask', { text: 'salut', trigger: 'text' });
    expect(r.error).toMatchObject({ code: -32603, message: 'Agent stopped' });
    expect(b.events).toEqual([]);
  });

  it('failed_service_build_leaves_brain_uninitialized', async () => {
    let failures = 1;
    const input = new PassThrough();
    const output = new PassThrough();
    const server = new RpcServer(input, output);
    const agentDeps = {
      get home() {
        if (failures-- > 0) throw new Error('construction impossible');
        return join(tmp(), 'home');
      },
    };
    const ctx = registerHandlers(server, '0.1.0', { agent: agentDeps });
    server.start();
    const replies: any[] = [];
    let buf = '';
    output.setEncoding('utf8');
    output.on('data', (d: string) => {
      buf += d;
      let i;
      while ((i = buf.indexOf('\n')) >= 0) {
        replies.push(JSON.parse(buf.slice(0, i)));
        buf = buf.slice(i + 1);
      }
    });
    const call = async (id: number, method: string, params?: object) => {
      input.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
      await until(() => replies.some((r) => r.id === id), method);
      return replies.find((r) => r.id === id);
    };
    const dbPath = join(tmp(), 'ifa.db');
    const stderr = vi.spyOn(process.stderr, 'write').mockImplementation(() => true);
    try {
      expect((await call(1, 'brain.init', { dbPath, dbKeyHex: KEY_A, hardware: HARDWARE })).error.code).toBe(-32603);
      expect(ctx.db).toBeNull();
      expect(ctx.agent).toBeNull();
      expect((await call(2, 'settings.get', { key: 'x' })).error.code).toBe(-32001);
      // Nouvel essai : réussit (la base n'est pas restée ouverte à moitié).
      expect((await call(3, 'brain.init', { dbPath, dbKeyHex: KEY_A, hardware: HARDWARE })).result).toEqual({ ok: true });
      expect(ctx.agent).not.toBeNull();
    } finally {
      stderr.mockRestore();
      await ctx.agent?.close();
      ctx.db?.close();
    }
  });
});

/** Faux modèle local suivi : chargements, retraits, état chargé. */
type TrackedLocal = FakeModel & { id: string; loads: number; retires: number; loaded: boolean };
function trackedLocal(id: string, script: FakeStep[], state: 'ready' | 'absent' = 'ready'): TrackedLocal {
  const m = Object.assign(new FakeModel(script, { kind: 'local', modelId: id, state }), { id, loads: 0, retires: 0, loaded: false });
  Object.assign(m, {
    load: async () => {
      m.loads++;
      m.loaded = true;
    },
    unload: async () => {
      m.loaded = false;
    },
    retire: async () => {
      m.retires++;
      m.loaded = false;
    },
  });
  return m;
}

/** GGUF recommandé « installé » : fichier creux de la taille attendue. */
function installRecommended(modelsDir: string, id: string): void {
  const entry = LOCAL_MODELS.find((m) => m.id === id)!;
  mkdirSync(join(modelsDir, 'llm'), { recursive: true });
  const fd = openSync(join(modelsDir, 'llm', entry.file), 'w');
  ftruncateSync(fd, entry.sizeBytes!);
  closeSync(fd);
}

describe('agent RPC, modèle local remplacé', () => {
  const SMALL = 'qwen3-1.7b-q4km';
  const MEDIUM = 'qwen3-4b-instruct-2507-q4km';

  async function localBrain(scripts: Record<string, FakeStep[][]>, states: Record<string, 'ready' | 'absent'> = {}) {
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    const built: TrackedLocal[] = [];
    const b = brain({
      core: { 'system.search': () => held.then(() => ({ items: [] })) },
      createLocal: (o) => {
        const m = trackedLocal(o.model.id, scripts[o.model.id]?.shift() ?? [], states[o.model.id] ?? 'ready');
        built.push(m);
        return m;
      },
    });
    const modelsDir = join(tmp(), 'models');
    installRecommended(modelsDir, MEDIUM);
    expect((await b.call('brain.init', { dbPath: join(tmp(), 'ifa.db'), dbKeyHex: KEY_A, hardware: HARDWARE, modelsDir })).result).toEqual({
      ok: true,
    });
    await until(() => built.length === 1, 'modèle local construit');
    return { b, built, release };
  }

  it('replaced_local_model_is_retired_mid_turn', async () => {
    const { b, built, release } = await localBrain({
      [SMALL]: [[callTools({ name: 'files_search', args: { query: 'rapport' } })]],
      [MEDIUM]: [[say('Rien trouvé.')]],
    });
    await until(() => built[0]!.loads === 1, 'modèle résident chargé');
    const { turnId } = (await b.call('agent.ask', { text: 'cherche le rapport', trigger: 'text' })).result;
    await until(() => b.coreCalls.some((c) => c.method === 'system.search'), 'outil en cours');
    // Changement de modèle pendant que le tour attend son outil.
    await b.call('settings.set', { key: 'models.local.model', value: MEDIUM });
    await until(() => built.length === 2 && built[0]!.retires === 1, 'ancien modèle retiré');
    release();
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'done', text: 'Rien trouvé.' });
    const [old, current] = built as [TrackedLocal, TrackedLocal];
    // Le second appel du tour est allé au nouveau modèle ; l'ancien n'est jamais rechargé.
    expect(old.calls).toBe(1);
    expect(current.calls).toBe(1);
    expect(old.loads).toBe(1);
    expect(old.loaded).toBe(false);
    expect(current.id).toBe(MEDIUM);
  });

  it('replaced_role_model_is_retired_mid_turn', async () => {
    // `general` tenu par un modèle de la bibliothèque ; `local_simple` absent.
    const { b, built, release } = await localBrain(
      { [MEDIUM]: [[callTools({ name: 'files_search', args: { query: 'rapport' } })], [say('Rien.')]] },
      { [SMALL]: 'absent' },
    );
    await b.call('settings.set', { key: 'models.roles', value: { general: { provider: 'local', model: MEDIUM }, complex: null, vision: null } });
    const { turnId } = (await b.call('agent.ask', { text: 'cherche le rapport', trigger: 'text' })).result;
    await until(() => b.coreCalls.some((c) => c.method === 'system.search'), 'outil en cours');
    const role = built.find((m) => m.id === MEDIUM)!;
    expect(role.calls).toBe(1);
    // Profil changé : modèles reconstruits, l'instance du rôle est retirée.
    await b.call('settings.set', { key: 'resources.profile', value: 'ultralight' });
    await until(() => role.retires === 1, 'instance du rôle retirée');
    release();
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'done', text: 'Rien.' });
    const roles = built.filter((m) => m.id === MEDIUM);
    expect(roles).toHaveLength(2);
    expect(roles[0]!.calls).toBe(1);
    expect(roles[1]!.calls).toBe(1);
    expect(roles[0]!.loads).toBe(0);
  });
});
