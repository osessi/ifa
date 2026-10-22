import { join } from 'node:path';
import { PassThrough } from 'node:stream';
import { afterEach, expect, vi } from 'vitest';
import type { AgentEventMessage } from '@ifa/protocol';
import { registerHandlers, type BrainContext, type HandlerDeps } from '../../src/handlers.js';
import { applyPreset } from '../../src/models/roles.js';
import type { CloudModelConfig } from '../../src/models/cloud.js';
import type { ModelClient } from '../../src/models/types.js';
import { RpcServer } from '../../src/rpc/server.js';
import type { FakeModel } from './fakeModel.js';
import { KEY_A } from '../helpers.js';

/**
 * Real brain (full RPC handlers) on in-memory streams, with a fake core answering its requests.
 * Shared by the agent and voice tests.
 */
export const HARDWARE = {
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

export const ECO = applyPreset('economique');
export const PREMIUM = applyPreset('premium');
const KEYS: Record<string, string> = {
  'provider.deepseek.api_key': 'cle-test-deepseek',
  'provider.anthropic.api_key': 'cle-test-anthropic',
};

type CoreFn = (params: Record<string, unknown>) => unknown;

export interface Brain {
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

export const tick = () => new Promise<void>((r) => setImmediate(r));
export async function until(pred: () => boolean, label = 'condition'): Promise<void> {
  for (let i = 0; i < 2_000; i++) {
    if (pred()) return;
    await tick();
  }
  throw new Error(`attente dépassée : ${label}`);
}

export const DEEPSEEK = `deepseek/${ECO.general!.model}`;
export const ANTHROPIC = `anthropic/${PREMIUM.general!.model}`;

export const ofTurn = (b: Brain, turnId: string) => b.events.filter((e) => e.turnId === turnId);
export const label = (e: AgentEventMessage) =>
  e.kind === 'state' ? `state ${e.state}` : e.kind === 'tool' ? `tool ${e.tool} ${e.status}` : e.kind;
export const finished = (b: Brain, turnId: string) => () => ofTurn(b, turnId).some((e) => e.kind === 'done' || e.kind === 'error');

/** Vrai si `sub` apparaît dans `list`, dans l'ordre. */
export const inOrder = (list: string[], sub: string[]) => {
  let i = 0;
  for (const x of list) if (x === sub[i]) i++;
  return i === sub.length;
};

export interface BrainOptions {
  cloud?: Record<string, FakeModel>;
  core?: Record<string, CoreFn>;
  onConfirm?: (ev: any, b: Brain) => void;
  home?: string;
  /** Network seen by the tools (weather); default: every request fails. */
  fetch?: typeof fetch;
  createLocal?: NonNullable<HandlerDeps['agent']>['createLocal'];
  memory?: NonNullable<HandlerDeps['agent']>['memory'];
  now?: () => Date;
  modules?: NonNullable<HandlerDeps['agent']>['modules'];
}

/** Test brain factory; the brains it creates are closed after each test. */
export function brainHarness(tmp: () => string) {
  const opened: Brain[] = [];
  afterEach(async () => {
    vi.useRealTimers();
    for (const b of opened.splice(0)) {
      b.ctx.daily?.close();
      await b.ctx.agent?.close();
      b.ctx.db?.close();
    }
  });

  /** Cerveau réel sur des flux en mémoire, faux cœur qui répond aux requêtes du cerveau. */
  function brain(opts: BrainOptions = {}): Brain {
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
        fetch:
          opts.fetch ??
          ((async () => {
            throw new Error('réseau interdit en test');
          }) as typeof fetch),
        home,
        timeZone: 'Africa/Porto-Novo',
        ...(opts.createLocal ? { createLocal: opts.createLocal } : {}),
        ...(opts.memory ? { memory: opts.memory } : {}),
        ...(opts.now ? { now: opts.now } : {}),
        ...(opts.modules ? { modules: opts.modules } : {}),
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
      'banners.watch': () => ({ ok: true, active: false }),
      'grants.sync': () => ({ revoked: 0 }),
      'system.quiet': () => ({ cameraInUse: false, fullscreen: false, recordingApp: null, micInUseByOther: false }),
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

  async function ready(b: Brain, roles = ECO): Promise<void> {
    expect((await b.init(join(tmp(), 'ifa.db'))).result).toEqual({ ok: true });
    expect((await b.call('settings.set', { key: 'models.roles', value: roles })).result).toEqual({ ok: true });
  }

  return { brain, ready };
}
