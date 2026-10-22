import { join } from 'node:path';
import type { AgentEventMessage } from '@ifa/protocol';
import { openDatabase, type Db } from '../../src/db/open.js';
import { ConfirmBroker } from '../../src/legba/confirm.js';
import { loadPolicy } from '../../src/legba/policy.js';
import { loadLocalOnlySources } from '../../src/legba/untrusted.js';
import { settingsPolicyOf } from '../../src/tasks/policy.js';
import { ScreenInterrupts } from '../../src/screen/loop.js';
import { ModelClients, type LocalModel } from '../../src/agent/router.js';
import { UndoStore, runTurn, type LoopDeps, type Turn, type TurnResult } from '../../src/agent/loop.js';
import type { CloudModelConfig } from '../../src/models/cloud.js';
import type { KeySource } from '../../src/models/custom.js';
import type { Route } from '../../src/models/local/classifier.js';
import type { ModelClient } from '../../src/models/types.js';
import { RemoteError } from '../../src/rpc/server.js';
import type { SecretEntry } from '../../src/secrets/store.js';
import { setSetting } from '../../src/settings/store.js';
import { createRegistry, settingsFromDb, type AnyToolSpec } from '../../src/tools/registry.js';
import type { AutomationApi, CoreClient, DailyApi } from '../../src/tools/types.js';
import type { StandingGrant } from '../../src/legba/gate.js';
import { KEY_A } from '../helpers.js';
import type { FakeModel } from './fakeModel.js';

export interface CoreCall {
  method: string;
  params: Record<string, unknown>;
}

type ConfirmEvent = Extract<AgentEventMessage, { kind: 'confirm' }>;
/** Réponse du test à une demande de confirmation ; `undefined` : laissée en attente. */
export type ConfirmReply = { approved: boolean; approval?: string } | undefined;

export interface HarnessOptions {
  /** Dossier temporaire (base, dossier personnel de Legba). */
  dir: string;
  /** Faux modèles en ligne, par `fournisseur/modèle`. */
  cloud?: Record<string, FakeModel>;
  local?: FakeModel | null;
  settings?: Record<string, unknown>;
  /** Clés présentes, par entrée (`anthropic`, `custom:<slug>`…). */
  keys?: Record<string, string>;
  classify?: Route | Error;
  core?: Record<string, (params: Record<string, unknown>) => unknown>;
  onConfirm?: (ev: ConfirmEvent, h: Harness) => ConfirmReply;
  now?: () => Date;
  daily?: DailyApi;
  automations?: AutomationApi;
  /** Database to use instead of a new one (shared with a `DailyService`). */
  db?: Db;
  standing?: StandingGrant;
  /** Registers the memory tools over the harness database (FTS only, no vector index). */
  memory?: boolean;
  /** Registers the screen tools (`computer_use`, `screen_look`). */
  screen?: boolean;
  /** Extra tools (installed modules' tools). */
  extraTools?: AnyToolSpec[];
}

export interface Harness {
  db: Db;
  home: string;
  deps: LoopDeps;
  events: AgentEventMessage[];
  coreCalls: CoreCall[];
  /** Requêtes réseau tentées par les outils (toutes refusées). */
  fetchCalls: string[];
  /** Entrées demandées au coffre (`secrets.get`). */
  keyRequests: string[];
  /** Clients en ligne construits. */
  created: Omit<CloudModelConfig, 'apiKey'>[];
  classifyCalls: number;
  broker: ConfirmBroker;
  run(text: string, over?: Partial<Turn>): Promise<TurnResult>;
  kinds(): string[];
  /** Reasons passed to the memory worker's `kick` by the memory tools. */
  kicks: string[];
}

let turnSeq = 0;

/** Agent complet sur une base temporaire : faux cœur, faux modèles, aucun réseau. */
export function agentHarness(opts: HarnessOptions): Harness {
  const db = opts.db ?? openDatabase(join(opts.dir, 'ifa.db'), KEY_A);
  for (const [key, value] of Object.entries(opts.settings ?? {})) setSetting(db, key, value);
  const home = join(opts.dir, 'home');
  const events: AgentEventMessage[] = [];
  const coreCalls: CoreCall[] = [];
  const keyRequests: string[] = [];
  const created: Omit<CloudModelConfig, 'apiKey'>[] = [];
  const fetchCalls: string[] = [];
  const kicks: string[] = [];

  const defaults: Record<string, (params: Record<string, unknown>) => unknown> = {
    'system.open': () => ({ ok: true, revealed: false }),
    'system.search': () => ({ items: [] }),
    'system.volume': (p) => ({ level: typeof p.level === 'number' ? p.level : 40, muted: false }),
    'system.media': () => ({ ok: true }),
    'system.trash': (p) => ({ trashedPath: `/corbeille/${String(p.path).split('/').pop()}`, undoToken: 'jeton-annulation' }),
    'system.move': () => ({ ok: true }),
    'apps.resolve': (p) => ({ bundleId: `com.exemple.${String(p.name).toLowerCase()}`, path: '/Applications/X.app' }),
  };
  const core: CoreClient = {
    request: (async (method: string, params: Record<string, unknown>) => {
      coreCalls.push({ method, params });
      const fn = opts.core?.[method] ?? defaults[method];
      if (!fn) throw new RemoteError(-32601, 'method not found');
      return fn(params);
    }) as CoreClient['request'],
  };

  const keys: KeySource = {
    async entry(provider): Promise<SecretEntry> {
      keyRequests.push(provider);
      return { value: opts.keys?.[provider] ?? null, origin: null };
    },
    async getCustom(slug): Promise<SecretEntry> {
      keyRequests.push(`custom:${slug}`);
      return { value: opts.keys?.[`custom:${slug}`] ?? null, origin: null };
    },
  };

  const settings = settingsFromDb(db);
  const now = opts.now ?? (() => new Date());
  const clients = new ModelClients({
    keys,
    settings,
    create: (cfg): ModelClient => {
      const { apiKey: _key, ...rest } = cfg;
      created.push(rest);
      const model = opts.cloud?.[`${cfg.provider}/${cfg.modelId}`];
      if (!model) throw new Error(`aucun faux modèle pour ${cfg.provider}/${cfg.modelId}`);
      return model;
    },
  });

  // Écoute des événements : les confirmations reçoivent la réponse du test hors de l'appel d'émission.
  let harness: Harness;
  const emit = (ev: AgentEventMessage) => {
    events.push(ev);
    if (ev.kind === 'confirm' && opts.onConfirm) {
      const reply = opts.onConfirm(ev, harness);
      if (reply) queueMicrotask(() => broker.answer(ev.requestId, reply.approved, reply.approval));
    }
  };
  const broker = new ConfirmBroker(emit);
  const registry = createRegistry(
    {
      core,
      fetch: (async (input: string | URL | Request) => {
        fetchCalls.push(String(input));
        throw new Error('réseau interdit en test');
      }) as typeof fetch,
      settings,
      now,
      timeZone: 'Africa/Porto-Novo',
      home,
      ...(opts.daily ? { daily: opts.daily } : {}),
      ...(opts.automations ? { automations: opts.automations } : {}),
      ...(opts.memory ? { memory: { db, index: null, embedder: () => null, kick: (r: string) => void kicks.push(r) } } : {}),
    },
    opts.screen
      ? {
          db,
          broker,
          emit,
          keys,
          clients,
          interrupts: new ScreenInterrupts(),
          policy: () => loadPolicy(db, home),
          localOnlySources: () => loadLocalOnlySources(db),
          policyOf: settingsPolicyOf(settingsFromDb(db)),
          // As the service: the core's `system.presence`, unknown when it fails.
          presence: () => core.request('system.presence', {}).catch(() => null),
          ...(opts.standing ? { standing: opts.standing } : {}),
        }
      : undefined,
    { extraTools: opts.extraTools ?? [] },
  );

  const local = opts.local === undefined ? null : opts.local;
  const deps: LoopDeps = {
    db,
    registry,
    core,
    broker,
    emit,
    keys,
    clients,
    local: local as LocalModel | null,
    undo: new UndoStore(() => now().getTime()),
    classify: async () => {
      harness.classifyCalls++;
      if (opts.classify instanceof Error) throw opts.classify;
      if (opts.classify === undefined) throw new Error('classifieur non prévu');
      return opts.classify;
    },
    settings,
    now,
    timeZone: 'Africa/Porto-Novo',
    home,
    ...(opts.standing ? { standing: opts.standing } : {}),
  };

  harness = {
    db,
    home,
    deps,
    events,
    coreCalls,
    fetchCalls,
    keyRequests,
    created,
    classifyCalls: 0,
    broker,
    run: (text, over = {}) =>
      runTurn(
        { turnId: `tour-${++turnSeq}`, text, trigger: 'text', signal: new AbortController().signal, ...over },
        deps,
      ),
    kicks,
    kinds: () => events.map((e) => (e.kind === 'state' ? `state ${e.state}` : e.kind)),
  };
  return harness;
}
