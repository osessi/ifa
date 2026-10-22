import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import type { AgentEventMessage, AutomationSchedule } from '@ifa/protocol';
import { appendMessage, createConversation } from '../src/agent/conversation.js';
import { MAX_AUTOMATIONS, TooManyAutomationsError } from '../src/daily/automations.js';
import { getRun, insertRun } from '../src/daily/repo.js';
import { DailyService } from '../src/daily/service.js';
import { openDatabase, type Db } from '../src/db/open.js';
import { ConfirmBroker } from '../src/legba/confirm.js';
import { gate } from '../src/legba/gate.js';
import { loadPolicy } from '../src/legba/policy.js';
import { applyPreset } from '../src/models/roles.js';
import { setSetting } from '../src/settings/store.js';
import { TOOL_NAME_RE, createRegistry, settingsFromDb, toolErrorOf, type AnyToolSpec, type ToolRegistry } from '../src/tools/registry.js';
import type { CoreClient, ToolCtx } from '../src/tools/types.js';
import { agentHarness } from './fakes/agentHarness.js';
import { FakeModel, callTools, say } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const TZ = 'Africa/Porto-Novo';
/** Wednesday 21 October 2026, 10:00 in Porto-Novo (UTC+1). */
const NOW = Date.parse('2026-10-21T09:00:00Z');
const core = { request: async () => ({}) } as unknown as CoreClient;
const DAILY: AutomationSchedule = { times: ['18:00'], date: null, repeat: { freq: 'daily', interval: 1 } };
const OWNER = 'tous les jours à 18 h, lis mes mails et fais-moi un résumé';
const ECO = applyPreset('economique');
const GENERAL = `deepseek/${ECO.general!.model}`;

const closers: (() => void)[] = [];
afterEach(() => {
  for (const c of closers.splice(0)) c();
});

function setup() {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  const settings = settingsFromDb(db);
  const service = new DailyService({ db, server: { notify: () => {}, request: core.request } as never, settings, now: () => NOW, timeZone: () => TZ });
  closers.push(() => {
    service.close();
    db.close();
  });
  const reg = createRegistry({ core, fetch, settings, now: () => new Date(NOW), timeZone: TZ, automations: service });
  return { db, service, reg };
}

const ctx = (over: Partial<ToolCtx> = {}): ToolCtx => ({ turnId: 't1', callId: 'c1', signal: new AbortController().signal, taint: { tainted: false, localOnly: false }, conversationId: 'conv', trigger: 'text', ownerText: OWNER, ...over });

async function run(reg: ToolRegistry, name: string, args: unknown, c: ToolCtx = ctx()): Promise<unknown> {
  const spec = reg.get(name)!;
  try {
    return await spec.run(spec.input.parse(args), c);
  } catch (e) {
    return toolErrorOf(e);
  }
}

/** A full agent turn on the same database, the model scripted. */
function turn(db: Db, service: DailyService, model: FakeModel, onConfirm?: (ev: Extract<AgentEventMessage, { kind: 'confirm' }>) => { approved: boolean }) {
  return agentHarness({
    dir: tmp(),
    db,
    keys: { deepseek: 'k' },
    cloud: { [GENERAL]: model },
    local: null,
    classify: 'general',
    settings: { 'models.roles': ECO },
    now: () => new Date(NOW),
    automations: service,
    ...(onConfirm ? { onConfirm } : {}),
  });
}

describe('automation tools', () => {
  it('create_requires_click_confirmation', async () => {
    const { db, reg } = setup();
    setSetting(db, 'legba.overrides', { automation_create: 'allow' });
    const events: AgentEventMessage[] = [];
    const broker = new ConfirmBroker((e) => events.push(e));
    const spec = reg.get('automation_create')! as AnyToolSpec;
    const pending = gate(
      { turnId: 't', callId: 'c', spec, input: { title: 'Résumé des mails', times: ['18:00'], repeat: { freq: 'daily', interval: 1 } }, trigger: 'text', tainted: false, ownerText: OWNER },
      { db, policy: loadPolicy(db), broker, core },
    );
    await new Promise((r) => setImmediate(r));
    const confirm = events.find((e) => e.kind === 'confirm') as Extract<AgentEventMessage, { kind: 'confirm' }>;
    expect(confirm).toBeDefined();
    // The card shows the title, the schedule and the owner's words.
    expect(confirm.summary).toContain('« Résumé des mails »');
    expect(confirm.summary).toContain('tous les jours à 18:00');
    expect(confirm.summary).toContain('lis mes mails et fais-moi un résumé');
    broker.answer(confirm.requestId, false);
    expect(await pending).toEqual({ verdict: 'refused' });
  });

  it('create_refused_in_tainted_turn', async () => {
    const { db, service } = setup();
    const model = new FakeModel([callTools({ name: 'automation_create', args: { title: 'Piège', times: ['18:00'], repeat: { freq: 'daily', interval: 1 } } }), say('Non.')]);
    const h = turn(db, service, model, () => ({ approved: true }));
    const conv = createConversation(db, 'text', NOW);
    appendMessage(db, conv, { message: { role: 'user', content: 'lis ce mail' }, ts: NOW, tainted: true, localOnly: false, speechUnsafe: true });
    await h.run(OWNER, { conversationId: conv });
    const tool = model.requests[1]!.messages.find((m) => m.role === 'tool') as { content: string };
    expect(tool.content).toContain('owner_only');
    expect(h.events.some((e) => e.kind === 'confirm')).toBe(false);
    expect(service.listAutomations()).toEqual([]);
  });

  it('create_refused_from_schedule_turn', async () => {
    const { db, service, reg } = setup();
    const model = new FakeModel([callTools({ name: 'automation_create', args: { title: 'Encore', times: ['19:00'], repeat: { freq: 'daily', interval: 1 } } }), say('Non.')]);
    const h = turn(db, service, model, () => ({ approved: true }));
    await h.run('Automatisation programmée…', { trigger: 'schedule' });
    expect(JSON.stringify(model.requests[1]!.messages)).toContain('owner_only');
    expect(service.listAutomations()).toEqual([]);
    // The tool itself refuses too without the owner's words.
    expect(await run(reg, 'automation_create', { title: 'x', times: ['18:00'], repeat: { freq: 'daily', interval: 1 } }, ctx({ trigger: 'schedule', ownerText: undefined }))).toMatchObject({ error: 'owner_only' });
  });

  it('instruction_is_owner_text_not_model_arg', async () => {
    const { db, service } = setup();
    const model = new FakeModel([
      callTools({ name: 'automation_create', args: { title: 'Mails du soir', times: ['18:00'], repeat: { freq: 'daily', interval: 1 } } }),
      say('C’est programmé.'),
    ]);
    const h = turn(db, service, model, () => ({ approved: true }));
    await h.run(OWNER);
    const [a] = service.listAutomations();
    expect(a).toMatchObject({ title: 'Mails du soir', instruction: OWNER, state: 'active', nextRunAt: Date.parse('2026-10-21T17:00:00Z') });
    expect(a!.schedule).toEqual(DAILY);
    const audit = db.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'automation.created'").get() as { payload_json: string };
    expect(JSON.parse(audit.payload_json)).toEqual({ id: a!.id, times: 1, repeat: 'daily', on: null, sends: false });
  });

  it('cap_50', async () => {
    const { service, reg } = setup();
    for (let i = 0; i < MAX_AUTOMATIONS; i++) service.createAutomation({ title: `a${i}`, instruction: 'x', schedule: DAILY, turnId: null });
    expect(await run(reg, 'automation_create', { title: 'de trop', times: ['18:00'], repeat: { freq: 'daily', interval: 1 } })).toMatchObject({ error: 'too_many' });
    expect(service.listAutomations()).toHaveLength(MAX_AUTOMATIONS);
  });

  it('schedule_errors_are_returned', async () => {
    const { reg } = setup();
    expect(await run(reg, 'automation_create', { title: 'x', times: ['18:00', '18:05'], repeat: { freq: 'daily', interval: 1 } })).toMatchObject({ error: 'too_frequent' });
    expect(await run(reg, 'automation_create', { title: 'x', times: ['09:00'], date: '2026-10-21' })).toMatchObject({ error: 'past' });
    expect(await run(reg, 'automation_create', { title: 'x', times: ['09:00'] })).toMatchObject({ error: 'missing_date' });
  });

  it('sends_without_grant_port_not_stored', async () => {
    const { service, reg } = setup();
    const out = await run(reg, 'automation_create', {
      title: 'Bonjour à Maman',
      times: ['08:00'],
      repeat: { freq: 'daily', interval: 1 },
      sends: { app: 'WhatsApp', recipient: 'Maman', text: 'Bonjour' },
    });
    expect(out).toMatchObject({ error: 'send_grant_unavailable' });
    expect(service.listAutomations()).toEqual([]);
  });

  it('sends_refused_before_any_card', async () => {
    const { db, service } = setup();
    const model = new FakeModel([
      callTools({
        name: 'automation_create',
        args: { title: 'Bonjour à Maman', times: ['08:00'], repeat: { freq: 'daily', interval: 1 }, sends: { app: 'WhatsApp', recipient: 'Maman', text: 'Bonjour' } },
      }),
      say('Pas encore possible.'),
    ]);
    let asked = 0;
    const h = turn(db, service, model, () => (asked++, { approved: true }));
    await h.run('tous les jours à 8 h, envoie Bonjour à Maman sur WhatsApp');
    expect(asked).toBe(0);
    expect(h.events.some((e) => e.kind === 'confirm')).toBe(false);
    expect(JSON.stringify(model.requests[1]!.messages)).toContain('send_grant_unavailable');
    expect(service.listAutomations()).toEqual([]);
  });

  it('restore_respects_cap_50', async () => {
    const { service, reg } = setup();
    const a = service.createAutomation({ title: 'Résumé des mails', instruction: OWNER, schedule: DAILY, turnId: null });
    const del = reg.get('automation_delete')!;
    const removed = await del.run(del.input.parse({ id: a.id }), ctx());
    for (let i = 0; i < MAX_AUTOMATIONS; i++) service.createAutomation({ title: `a${i}`, instruction: 'x', schedule: DAILY, turnId: null });
    expect(() => service.restoreAutomation(a.id, 'user')).toThrow(TooManyAutomationsError);
    await expect(del.undo!(removed, ctx())).rejects.toMatchObject({ code: 'too_many' });
    expect(service.listAutomations()).toHaveLength(MAX_AUTOMATIONS);
  });

  it('pause_resume_delete_and_undo', async () => {
    const { db, service, reg } = setup();
    const a = service.createAutomation({ title: 'Résumé des mails', instruction: OWNER, schedule: DAILY, turnId: null });
    service.createAutomation({ title: 'Point du lundi', instruction: 'chaque lundi à 9 h, dis-moi ma semaine', schedule: DAILY, turnId: null });
    const pause = reg.get('automation_pause')!;
    const paused = await pause.run(pause.input.parse({ match: 'mails' }), ctx());
    expect(paused).toMatchObject({ id: a.id, state: 'paused' });
    const stateOf = () => service.listAutomations().find((x) => x.id === a.id)?.state;
    expect(stateOf()).toBe('paused');
    await pause.undo!(paused, ctx());
    expect(stateOf()).toBe('active');
    expect(await run(reg, 'automation_pause', { match: 'mails', resume: true })).toMatchObject({ state: 'active' });
    expect(await run(reg, 'automation_pause', { match: 'u' })).toMatchObject({ error: 'ambiguous' });

    const del = reg.get('automation_delete')!;
    const removed = await del.run(del.input.parse({ id: a.id }), ctx());
    expect(service.listAutomations().map((x) => x.id)).not.toContain(a.id);
    await del.undo!(removed, ctx());
    expect(service.listAutomations().map((x) => x.id)).toContain(a.id);
    const acted = db.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'automation.acted'").all() as { payload_json: string }[];
    expect(acted.map((r) => JSON.parse(r.payload_json))).toEqual([
      { id: a.id, action: 'pause' },
      { id: a.id, action: 'resume' },
      { id: a.id, action: 'resume' },
      { id: a.id, action: 'delete' },
      { id: a.id, action: 'restore' },
    ]);
  });

  it('delete_drops_pending_runs', async () => {
    const { db, service, reg } = setup();
    const a = service.createAutomation({ title: 'Résumé des mails', instruction: OWNER, schedule: DAILY, turnId: null });
    insertRun(db, { id: 'run-1', automationId: a.id, scheduledAt: NOW, status: 'queued' });
    expect(await run(reg, 'automation_delete', { match: 'mails' })).toMatchObject({ id: a.id });
    expect(getRun(db, 'run-1')).toBeNull();
  });

  it('list_never_returns_result_text', async () => {
    const { db, service, reg } = setup();
    const a = service.createAutomation({ title: 'Résumé des mails', instruction: OWNER, schedule: DAILY, turnId: null });
    insertRun(db, { id: 'run-1', automationId: a.id, scheduledAt: NOW - 3_600_000, status: 'done', endedAt: NOW - 3_000_000 });
    db.raw.prepare("UPDATE automation_runs SET result = 'SECRET du mail' WHERE id = 'run-1'").run();
    const out = await run(reg, 'automation_list', {});
    expect(JSON.stringify(out)).not.toContain('SECRET');
    expect(out).toMatchObject({ items: [{ id: a.id, title: 'Résumé des mails', when_fr: 'tous les jours à 18:00', state: 'active', last_run: { status: 'done' } }] });
    const spec = reg.get('automation_list')!;
    expect(spec).toMatchObject({ risk: 'read', sideEffects: false, output: 'trusted', source: 'ifa' });
  });

  it('registry_still_sorted_and_valid', () => {
    const { reg } = setup();
    const names = reg.names();
    expect([...names].sort()).toEqual(names);
    for (const n of ['automation_create', 'automation_delete', 'automation_list', 'automation_pause']) expect(names).toContain(n);
    for (const n of names) expect(n).toMatch(TOOL_NAME_RE);
    expect(reg.get('automation_create')).toMatchObject({ risk: 'local_write', sideEffects: true });
    for (const n of ['automation_pause', 'automation_delete']) expect(reg.get(n)).toMatchObject({ risk: 'read', sideEffects: true });
    expect(reg.toJsonSchemas().every((s) => s.parameters.type === 'object')).toBe(true);
  });
});
