import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import type { AgentEventMessage } from '@ifa/protocol';
import { appendMessage, createConversation } from '../src/agent/conversation.js';
import { openDatabase, type Db } from '../src/db/open.js';
import { ConfirmBroker } from '../src/legba/confirm.js';
import { gate } from '../src/legba/gate.js';
import { loadPolicy } from '../src/legba/policy.js';
import { applyPreset } from '../src/models/roles.js';
import { createRegistry, renderToolOutput, toolErrorOf, type AnyToolSpec, type ToolRegistry } from '../src/tools/registry.js';
import type { CoreClient, ToolCtx } from '../src/tools/types.js';
import { FakeDaily, seededDaily } from './fakes/fakeDaily.js';
import { agentHarness, type Harness } from './fakes/agentHarness.js';
import { FakeModel, callTools, say } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const TZ = 'Europe/Paris';
/** Monday 19 October 2026, 10:00 in Paris (UTC+2 until the 25th). */
const NOW = Date.parse('2026-10-19T08:00:00Z');
const core = { request: async () => ({}) } as unknown as CoreClient;

const opened: (Db | Harness)[] = [];
afterEach(() => {
  for (const o of opened.splice(0)) ('db' in o ? o.db : o).close();
});

function setup(daily: FakeDaily = new FakeDaily(() => NOW, TZ)): { reg: ToolRegistry; daily: FakeDaily } {
  const reg = createRegistry({ core, fetch, settings: { get: () => null }, now: () => new Date(NOW), timeZone: TZ, daily });
  return { reg, daily };
}

const ctx = (over: Partial<ToolCtx> = {}): ToolCtx => ({ turnId: 'turn-1', callId: 'c1', signal: new AbortController().signal, taint: { tainted: false, localOnly: false }, conversationId: 'conv', ...over });

async function run(reg: ToolRegistry, name: string, args: unknown, c: ToolCtx = ctx()): Promise<unknown> {
  const spec = reg.get(name)!;
  try {
    return await spec.run(spec.input.parse(args), c);
  } catch (e) {
    return toolErrorOf(e);
  }
}

describe('reminder tools', () => {
  it('create_wednesday_15h', async () => {
    const { reg, daily } = setup();
    const out = await run(reg, 'reminder_create', { text: 'Appeler le comptable', at: '2026-10-21T15:00' });
    expect(out).toEqual({ id: 'r1', when_fr: 'mercredi 21 octobre à 15:00' });
    const row = daily.reminders.get('r1')!;
    expect(row.dueAt).toBe(Date.parse('2026-10-21T13:00:00Z'));
    expect(row).toMatchObject({ title: 'Appeler le comptable', createdBy: 'agent', turnId: 'turn-1', speechUnsafe: false });
    expect(reg.get('reminder_create')!.summarize({ text: 'Appeler\nle comptable', at: '2026-10-21T15:00' })).toBe(
      'Créer le rappel « Appeler le comptable » pour mercredi 21 octobre à 15:00',
    );
  });

  it('create_in_past_is_error', async () => {
    const { reg, daily } = setup();
    expect(await run(reg, 'reminder_create', { text: 'Trop tard', at: '2026-10-18T15:00' })).toMatchObject({ error: 'past' });
    expect(daily.reminders.size).toBe(0);
  });

  it('weekly_repeat_without_days_is_error', async () => {
    const { reg } = setup();
    const out = await run(reg, 'reminder_create', { text: 'Sport', at: '2026-10-20T18:00', repeat: { freq: 'weekly' } });
    expect(out).toMatchObject({ error: 'invalid_repeat' });
  });

  it('change_ambiguous_lists_candidates', async () => {
    const daily = new FakeDaily(() => NOW, TZ);
    const base = { createdBy: 'user' as const, speechUnsafe: false, turnId: null };
    daily.createReminder({ ...base, title: 'Appeler Éric', at: NOW + 3_600_000 });
    daily.createReminder({ ...base, title: 'appeler la banque', at: NOW + 7_200_000 });
    daily.createReminder({ ...base, title: 'Sortir le chien', at: NOW + 7_200_000 });
    daily.log.length = 0;
    const { reg } = setup(daily);
    const out = await run(reg, 'reminder_change', { match: 'APPELER', action: 'snooze', minutes: 10 });
    expect(out).toMatchObject({
      error: 'ambiguous',
      candidates: [
        { id: 'r1', title: 'Appeler Éric', when_fr: 'lundi 19 octobre à 11:00' },
        { id: 'r2', title: 'appeler la banque', when_fr: 'lundi 19 octobre à 12:00' },
      ],
    });
    expect(daily.log).toEqual([]);
    // Accent-insensitive: one match acts.
    expect(await run(reg, 'reminder_change', { match: 'eric', action: 'snooze', minutes: 10 })).toMatchObject({
      id: 'r1',
      when_fr: 'lundi 19 octobre à 10:10',
    });
    expect(daily.log).toEqual([{ op: 'actOnReminder', id: 'r1', by: 'agent', action: 'snooze' }]);
  });

  it('done_without_id_targets_ringing', async () => {
    const { reg, daily } = setup(seededDaily(() => NOW, TZ));
    expect(await run(reg, 'reminder_done', {})).toMatchObject({ id: 'r2', when_fr: null });
    expect(daily.reminders.get('r2')!.state).toBe('done');
    expect(daily.reminders.get('r1')!.state).toBe('scheduled');
    expect(await run(reg, 'reminder_done', {})).toMatchObject({ error: 'nothing_ringing' });
  });

  it('undo_create_cancels', async () => {
    const { reg, daily } = setup();
    const spec = reg.get('reminder_create')!;
    const out = await spec.run(spec.input.parse({ text: 'Réunion', at: '2026-10-20T09:00' }), ctx());
    await spec.undo!(out, ctx());
    expect(daily.reminders.get('r1')!.state).toBe('cancelled');
  });

  it('undo_done_restores_ringing', async () => {
    const { reg, daily } = setup(seededDaily(() => NOW, TZ));
    const spec = reg.get('reminder_done')!;
    const before = daily.reminders.get('r2')!;
    const out = await spec.run({}, ctx());
    await spec.undo!(out, ctx());
    expect(daily.reminders.get('r2')).toEqual(before);
  });

  it('list_is_trusted_and_filtered_by_range', async () => {
    const { reg } = setup(seededDaily(() => NOW, TZ));
    expect(reg.get('reminder_list')).toMatchObject({ output: 'trusted', source: 'ifa', sideEffects: false });
    const out = (await run(reg, 'reminder_list', { range: 'tomorrow' })) as { items: unknown[] };
    expect(out.items).toEqual([]);
    const today = (await run(reg, 'reminder_list', { range: 'today' })) as { items: { title: string }[] };
    expect(today.items.map((i) => i.title)).toEqual(['Appeler la banque', 'Acheter du pain']);
  });

  it('ambiguous_output_keeps_the_flag_off_the_model_view', async () => {
    const daily = seededDaily(() => NOW, TZ);
    daily.reminders.set('r1', { ...daily.reminders.get('r1')!, speechUnsafe: true });
    const { reg } = setup(daily);
    const out = await run(reg, 'reminder_change', { match: 'a', action: 'cancel' });
    // The marker is a symbol key and the flag is not in the view: neither reaches the JSON the model sees.
    const text = renderToolOutput(reg.get('reminder_change')!, out);
    expect(text).not.toMatch(/untrusted|speech/i);
    expect(Object.getOwnPropertySymbols(out)).toHaveLength(1);
  });

  it('undo_after_newer_ring_keeps_bookkeeping', async () => {
    const { reg, daily } = setup(seededDaily(() => NOW, TZ));
    const spec = reg.get('reminder_change')!;
    const out = await spec.run(spec.input.parse({ action: 'snooze', minutes: 10 }), ctx());
    const snoozed = daily.reminders.get('r2')!;
    expect(snoozed).toMatchObject({ state: 'scheduled', dueAt: NOW + 600_000 });
    expect(daily.ringing()).toEqual([]);
    // The snoozed reminder rings again before the owner asks to undo.
    const rung = { ...snoozed, state: 'ringing' as const, repeats: 1, updatedAt: NOW + 600_000 };
    daily.reminders.set('r2', rung);
    await expect(spec.undo!(out, ctx())).rejects.toMatchObject({ code: 'undo_unavailable' });
    expect(daily.reminders.get('r2')).toEqual(rung);
  });

  it('too_many_active_reminders', async () => {
    const daily = new FakeDaily(() => NOW, TZ);
    for (let i = 0; i < 500; i++) daily.createReminder({ title: `r${i}`, at: NOW + 3_600_000, createdBy: 'user', speechUnsafe: false, turnId: null });
    const { reg } = setup(daily);
    expect(await run(reg, 'reminder_create', { text: 'Encore', at: '2026-10-21T15:00' })).toMatchObject({ error: 'too_many' });
    expect(await run(reg, 'task_add', { title: 'Encore', due: '2026-10-21T15:00', remind: true })).toMatchObject({ error: 'too_many' });
    expect(daily.tasks.size).toBe(0);
  });
});

describe('task tools', () => {
  it('add_with_remind_links_a_reminder', async () => {
    const { reg, daily } = setup();
    const out = await run(reg, 'task_add', { title: 'Payer le loyer', due: '2026-10-20T09:00', remind: true });
    expect(out).toEqual({ id: 't1', reminder_id: 'r2' });
    expect(daily.reminders.get('r2')).toMatchObject({ taskId: 't1', dueAt: Date.parse('2026-10-20T07:00:00Z') });
    expect(await run(reg, 'task_add', { title: 'Sans date', remind: true })).toMatchObject({ error: 'missing_due' });
  });

  it('undo_remove_restores', async () => {
    const { reg, daily } = setup(seededDaily(() => NOW, TZ));
    const spec = reg.get('task_remove')!;
    const out = await spec.run(spec.input.parse({ match: 'LAIT' }), ctx());
    expect(daily.tasks.get('t3')!.status).toBe('deleted');
    await spec.undo!(out, ctx());
    expect(daily.tasks.get('t3')!.status).toBe('open');
  });

  it('task_done_stops_linked_reminder_and_undo_restores_it', async () => {
    const { reg, daily } = setup();
    await run(reg, 'task_add', { title: 'Payer le loyer', due: '2026-10-20T09:00', remind: true });
    const linked = daily.reminders.get('r2')!;
    for (const name of ['task_done', 'task_remove']) {
      const spec = reg.get(name)!;
      const out = await spec.run(spec.input.parse({ match: 'loyer' }), ctx());
      expect(daily.reminders.get('r2')!.state, name).toBe('cancelled');
      await spec.undo!(out, ctx());
      expect(daily.reminders.get('r2'), name).toEqual(linked);
      expect(daily.tasks.get('t1')!.status, name).toBe('open');
    }
  });

  it('status_change_does_not_mark_speech_unsafe', async () => {
    const { reg, daily } = setup(seededDaily(() => NOW, TZ));
    await run(reg, 'task_done', { match: 'lait' }, ctx({ speechUnsafe: true }));
    expect(daily.tasks.get('t3')!.speechUnsafe).toBe(false);
  });

  it('done_then_list', async () => {
    const { reg, daily } = setup(seededDaily(() => NOW, TZ));
    expect(await run(reg, 'task_done', { match: 'lait' })).toMatchObject({ id: 't3', was: 'open' });
    expect(daily.tasks.get('t3')!.status).toBe('done');
    expect(await run(reg, 'task_list', {})).toEqual({ items: [] });
    expect(await run(reg, 'task_done', {})).toMatchObject({ error: 'missing_target' });
  });

  it('no_daily_service_is_unavailable', async () => {
    const reg = createRegistry({ core, fetch, settings: { get: () => null }, now: () => new Date(NOW), timeZone: TZ });
    expect(await run(reg, 'task_list', {})).toMatchObject({ error: 'unavailable' });
  });
});

describe('Legba', () => {
  function gateDeps(events: AgentEventMessage[]) {
    const dir = tmp();
    const db = openDatabase(join(dir, 'ifa.db'), KEY_A);
    opened.push(db);
    return { db, policy: loadPolicy(db, dir), broker: new ConfirmBroker((e) => events.push(e)), core };
  }
  const mutating = (reg: ToolRegistry) => reg.list().filter((s) => s.name.startsWith('reminder_') || s.name.startsWith('task_'));
  const SAMPLE: Record<string, unknown> = {
    reminder_create: { text: 'x', at: '2026-10-21T15:00' },
    reminder_change: { match: 'x', action: 'cancel' },
    reminder_done: {},
    task_add: { title: 'x' },
    task_done: { match: 'x' },
    task_remove: { match: 'x' },
  };

  it('clean_turn_creates_without_confirmation', async () => {
    const { reg } = setup();
    const events: AgentEventMessage[] = [];
    const deps = gateDeps(events);
    for (const spec of mutating(reg).filter((s) => s.sideEffects)) {
      const r = await gate({ turnId: 't', callId: spec.name, spec: spec as AnyToolSpec, input: SAMPLE[spec.name], trigger: 'voice', tainted: false }, deps);
      expect(r, spec.name).toEqual({ verdict: 'run' });
    }
    expect(events).toEqual([]);
  });

  it('tainted_turn_requires_confirmation', async () => {
    const { reg } = setup();
    const events: AgentEventMessage[] = [];
    const deps = gateDeps(events);
    const sideEffects = mutating(reg).filter((s) => s.sideEffects);
    expect(sideEffects.map((s) => s.name).sort()).toEqual(Object.keys(SAMPLE).sort());
    for (const spec of sideEffects) {
      expect(spec.undo, spec.name).toBeTypeOf('function');
      const pending = gate({ turnId: spec.name, callId: spec.name, spec: spec as AnyToolSpec, input: SAMPLE[spec.name], trigger: 'text', tainted: true }, deps);
      await new Promise((r) => setImmediate(r));
      const confirm = events.find((e) => e.kind === 'confirm' && e.tool === spec.name) as Extract<AgentEventMessage, { kind: 'confirm' }>;
      expect(confirm, spec.name).toBeDefined();
      deps.broker.answer(confirm.requestId, false);
      expect(await pending).toEqual({ verdict: 'refused' });
    }
    // Reading lists stays free even on a tainted turn.
    const list = reg.get('task_list')!;
    expect(await gate({ turnId: 'l', callId: 'l', spec: list, input: {}, trigger: 'text', tainted: true }, deps)).toEqual({ verdict: 'run' });
  });
});

describe('agent loop', () => {
  const ECO = applyPreset('economique');
  const GENERAL = `deepseek/${ECO.general!.model}`;
  const harness = (model: FakeModel, daily: FakeDaily) => {
    const h = agentHarness({
      dir: tmp(),
      keys: { deepseek: 'k', dashscope: 'k' },
      cloud: { [GENERAL]: model },
      local: null,
      classify: 'general',
      settings: { 'models.roles': ECO },
      now: () => new Date(NOW),
      daily,
      onConfirm: () => ({ approved: false }),
    });
    opened.push(h);
    return h;
  };

  it('speech_flag_copied_from_turn', async () => {
    const daily = new FakeDaily(() => NOW, 'Africa/Porto-Novo');
    const model = new FakeModel([
      callTools({ name: 'reminder_create', args: { text: 'Appeler‮Nadia', at: '2026-10-21T15:00' } }),
      say('C’est noté.'),
    ]);
    const h = harness(model, daily);
    const conv = createConversation(h.db, 'text', NOW);
    appendMessage(h.db, conv, { message: { role: 'user', content: 'lis ce fichier' }, ts: NOW, tainted: false, localOnly: false, speechUnsafe: true });
    await h.run('rappelle-moi mercredi à 15 h', { conversationId: conv, turnId: 'turn-speech' });
    expect(daily.reminders.get('r1')).toMatchObject({ speechUnsafe: true, turnId: 'turn-speech', title: 'Appeler Nadia' });
    const ok = h.events.find((e) => e.kind === 'tool' && e.status === 'ok');
    expect(ok).toMatchObject({ tool: 'reminder_create', undoable: true, summary: 'Créer le rappel « Appeler Nadia » pour mercredi 21 octobre à 15:00' });
  });

  it('clean_turn_flag_is_false', async () => {
    const daily = new FakeDaily(() => NOW, 'Africa/Porto-Novo');
    const model = new FakeModel([callTools({ name: 'task_add', args: { title: 'Acheter du pain' } }), say('Ajouté.')]);
    await harness(model, daily).run('ajoute acheter du pain à mes tâches');
    expect(daily.tasks.get('t1')).toMatchObject({ speechUnsafe: false, createdBy: 'agent' });
  });

  const listTurn = async (daily: FakeDaily, tool: string, args: object) => {
    const model = new FakeModel([callTools({ name: tool, args }), say('Voilà.')]);
    const h = harness(model, daily);
    const res = await h.run('qu’est-ce que j’ai à faire ?');
    const toolMsg = model.requests[1]!.messages.find((m) => m.role === 'tool') as { content: unknown };
    return { res, h, wrapped: JSON.stringify(toolMsg.content).includes('ifa:donnees-externes source=\\"ifa\\"') };
  };

  it('list_of_owner_items_stays_clean', async () => {
    for (const tool of ['task_list', 'reminder_list']) {
      const { res, wrapped } = await listTurn(seededDaily(() => NOW, 'Africa/Porto-Novo'), tool, {});
      expect(res.speechUnsafe, tool).toBe(false);
      expect(wrapped, tool).toBe(false);
    }
  });

  it('list_with_unsafe_item_taints', async () => {
    const daily = seededDaily(() => NOW, 'Africa/Porto-Novo');
    daily.tasks.set('t3', { ...daily.tasks.get('t3')!, speechUnsafe: true });
    const { res, wrapped } = await listTurn(daily, 'task_list', {});
    expect(res.speechUnsafe).toBe(true);
    expect(wrapped).toBe(true);
  });

  it('clean_ambiguity_stays_clean_and_is_not_undoable', async () => {
    const { res, h, wrapped } = await listTurn(seededDaily(() => NOW, 'Africa/Porto-Novo'), 'reminder_change', { match: 'a', action: 'cancel' });
    expect(res.speechUnsafe).toBe(false);
    expect(wrapped).toBe(false);
    expect(h.events.find((e) => e.kind === 'tool' && e.status === 'ok')).toMatchObject({ undoable: false });
  });

  it('ambiguity_candidates_taint_the_turn', async () => {
    const daily = seededDaily(() => NOW, 'Africa/Porto-Novo');
    daily.reminders.set('r1', { ...daily.reminders.get('r1')!, speechUnsafe: true });
    const model = new FakeModel([
      callTools({ name: 'reminder_change', args: { match: 'a', action: 'cancel' } }),
      callTools({ name: 'reminder_done', args: {} }),
      say('Lequel ?'),
    ]);
    const h = harness(model, daily);
    const res = await h.run('annule le rappel');
    // A candidate written by a tainted turn reached the model wrapped, so the next mutating call needed a click (refused).
    expect(res.speechUnsafe).toBe(true);
    const toolMsg = model.requests[1]!.messages.find((m) => m.role === 'tool') as { content: unknown };
    expect(JSON.stringify(toolMsg.content)).toContain('ifa:donnees-externes source=\\"ifa\\"');
    expect(h.events.some((e) => e.kind === 'confirm' && e.tool === 'reminder_done')).toBe(true);
    expect(daily.log).toEqual([]);
  });

  it('ambiguity_is_not_undoable', async () => {
    const daily = seededDaily(() => NOW, 'Africa/Porto-Novo');
    const model = new FakeModel([callTools({ name: 'task_remove', args: { match: 'acheter' } }), say('Lequel ?')]);
    daily.addTask({ title: 'Acheter des œufs', createdBy: 'user', speechUnsafe: false });
    const h = harness(model, daily);
    await h.run('supprime la tâche acheter');
    const ev = h.events.find((e) => e.kind === 'tool' && e.status === 'ok') as Extract<AgentEventMessage, { kind: 'tool' }>;
    expect(ev.undoable).toBe(false);
    expect(h.deps.undo.take(ev.callId)).toBeNull();
  });
});
