import { join } from 'node:path';
import type { AgentEventMessage } from '@ifa/protocol';
import { openDatabase, type Db } from '../../src/db/open.js';
import { ConfirmBroker } from '../../src/legba/confirm.js';
import { policyFromSettings } from '../../src/legba/policy.js';
import type { KeySource } from '../../src/models/custom.js';
import { applyPreset } from '../../src/models/roles.js';
import type { CompleteResult, ModelClient } from '../../src/models/types.js';
import { ScreenInterrupts, runScreenTask, type ScreenDeps, type ScreenTask } from '../../src/screen/loop.js';
import { SCREEN_STEP_TOOL } from '../../src/screen/actions.js';
import { appsOpenTool } from '../../src/tools/apps.js';
import { FakeModel, type FakeStep } from './fakeModel.js';
import { fakeScreenCore, type FakeScreenCore, type FakeScreenOptions } from './fakeScreenCore.js';
import { KEY_A } from '../helpers.js';
import { settingsPolicyOf, type PolicyOf } from '../../src/tasks/policy.js';

export const ECO = applyPreset('economique');
const keys: KeySource = {
  entry: async (p) => ({ value: `key-${p}`, origin: p === 'dashscope' ? 'https://dashscope-intl.aliyuncs.com' : null }),
  getCustom: async () => ({ value: null, origin: null }),
};

let seq = 0;
/** One `screen_step` call (the model's whole answer for a step). */
export const step = (action: unknown, intent = 'navigate', thought = 'je continue'): CompleteResult => ({
  text: '',
  toolCalls: [{ id: `s${++seq}`, name: SCREEN_STEP_TOOL, args: { thought, intent, action } }],
  usage: { inputTokens: 100, outputTokens: 20 },
  finish: 'tool_calls',
});

export type Approve = boolean | ((ev: Extract<AgentEventMessage, { kind: 'confirm' }>) => boolean);

export interface ScreenHarness {
  db: Db;
  model: FakeModel;
  core: FakeScreenCore;
  deps: ScreenDeps;
  events: AgentEventMessage[];
  interrupts: ScreenInterrupts;
  run(over?: Partial<ScreenTask>): ReturnType<typeof runScreenTask>;
}

/** Screen loop on a fake core and a scripted vision model; the owner answers with `approve`. */
export function screenHarness(
  dir: string,
  script: FakeStep[],
  screen: FakeScreenOptions,
  opts: { approve?: Approve; settings?: Record<string, unknown>; onEvent?: (ev: AgentEventMessage) => void; policyOf?: PolicyOf } = {},
): ScreenHarness {
  const db = openDatabase(join(dir, 'ifa.db'), KEY_A);
  const model = new FakeModel(script);
  const core = fakeScreenCore(screen);
  const events: AgentEventMessage[] = [];
  const broker: ConfirmBroker = new ConfirmBroker((ev) => {
    events.push(ev);
    opts.onEvent?.(ev);
    if (ev.kind !== 'confirm' || opts.approve === undefined) return;
    const yes = typeof opts.approve === 'function' ? opts.approve(ev) : opts.approve;
    queueMicrotask(() => broker.answer(ev.requestId, yes, yes && ev.action ? 'click-token' : undefined));
  });
  const values: Record<string, unknown> = { 'models.roles': ECO, ...opts.settings };
  const settings = { get: (key: string) => values[key] };
  const interrupts = new ScreenInterrupts();
  const deps: ScreenDeps = {
    core,
    db,
    broker,
    emit: (ev) => events.push(ev),
    settings,
    keys,
    clients: { get: async (): Promise<ModelClient> => model },
    interrupts,
    toolNames: () => ['computer_use', 'files_trash', 'screen_look'],
    policy: () => policyFromSettings((k) => values[k] ?? null, dir),
    appsOpen: appsOpenTool({ core, fetch: globalThis.fetch, settings, now: () => new Date() }),
    localOnlySources: () => ['whatsapp'],
    policyOf: opts.policyOf ?? settingsPolicyOf(settings),
    // The owner away from an unlocked Mac: runs no owner started may use the screen.
    presence: async () => ({ idleMs: 600_000, locked: false }),
  };
  const run = (over: Partial<ScreenTask> = {}) =>
    runScreenTask({ turnId: 't1', goal: 'chercher la météo à Cotonou', trigger: 'text', signal: new AbortController().signal, ...over }, deps);
  return { db, model, core, deps, events, interrupts, run };
}
