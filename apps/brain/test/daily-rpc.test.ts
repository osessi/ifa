import { join } from 'node:path';
import { ErrorCode, panelSnapshotSchema } from '@ifa/protocol';
import { describe, expect, it, vi } from 'vitest';
import { ActionFeed } from '../src/daily/feed.js';
import { TooManyRemindersError } from '../src/daily/reminders.js';
import { getReminder, insertRecap, insertTask, listRules } from '../src/daily/repo.js';
import { getSetting } from '../src/settings/store.js';
import { DEEPSEEK, ECO, brainHarness, finished, tick, until, type Brain } from './fakes/brainRpc.js';
import { FakeModel, callTools, say } from './fakes/fakeModel.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();
const { brain, ready } = brainHarness(tmp);

const MIN = 60_000;
const T0 = Date.UTC(2026, 9, 21, 9, 0);

const dailyEvents = (b: Brain) => b.written.filter((m) => m.method === 'daily.event').map((m) => m.params);
const panelChanges = (b: Brain) => dailyEvents(b).filter((e) => e.kind === 'panel_changed').length;
const spoken = (b: Brain) => b.written.filter((m) => m.method === 'voice.reply').map((m) => m.params);
const notify = (b: Brain, method: string, params: object) =>
  b.input.write(JSON.stringify({ jsonrpc: '2.0', method, params }) + '\n');
const fakeClock = () => vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'], now: T0 });
/** Fake time forward, then lets the scheduler's deliveries (a quiet probe to the fake core) settle. */
async function advance(ms: number): Promise<void> {
  vi.advanceTimersByTime(ms);
  for (let i = 0; i < 20; i++) await tick();
}

describe('daily RPC', () => {
  it('brain_init_starts_daily_service', async () => {
    const b = brain();
    const before = await b.call('panel.snapshot');
    expect(before.error.code).toBe(ErrorCode.NotInitialized);
    await ready(b);
    const after = await b.call('panel.snapshot');
    expect(panelSnapshotSchema.parse(after.result)).toEqual({
      reminders: [],
      tasks: [],
      jobs: [],
      actions: [],
      dnd: { until: null, auto: null },
      lastRecapId: null,
    });
    // The core learns the do-not-disturb state once the service starts.
    await until(() => dailyEvents(b).some((e) => e.kind === 'dnd'), 'dnd sync');
  });

  it('create_list_act_roundtrip', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    const { id } = (await b.call('reminders.create', { title: 'Appeler le comptable', at: T0 + 60 * MIN })).result;
    const active = (await b.call('reminders.list', { status: 'active', limit: 10 })).result.items;
    expect(active).toEqual([expect.objectContaining({ id, title: 'Appeler le comptable', state: 'scheduled', createdBy: 'user' })]);
    expect(getReminder(b.ctx.db!, id)!.speechUnsafe).toBe(false);
    expect((await b.call('reminders.act', { id, action: 'done' })).result).toEqual({ ok: true });
    expect((await b.call('reminders.list', { status: 'active', limit: 10 })).result.items).toEqual([]);
    expect((await b.call('reminders.list', { status: 'done', limit: 10 })).result.items[0]).toMatchObject({ id, state: 'done' });
    expect(dailyEvents(b)).toContainEqual({ kind: 'alert_closed', id: `reminder:${id}`, reason: 'done' });
    // Already finished: nothing to act on.
    expect((await b.call('reminders.act', { id, action: 'cancel' })).result).toEqual({ ok: false });
  });

  it('ui_create_rejects_past', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    for (const at of [T0 - 1, T0, T0 + 6 * 365 * 86_400_000]) {
      expect((await b.call('reminders.create', { title: 'x', at })).error.code).toBe(ErrorCode.InvalidParams);
    }
    // A title made only of control characters is empty once cleaned.
    expect((await b.call('reminders.create', { title: '\u0007\n', at: T0 + MIN })).error.code).toBe(ErrorCode.InvalidParams);
    const { id } = (await b.call('reminders.create', { title: 'x', at: T0 + MIN })).result;
    expect((await b.call('reminders.act', { id, action: 'reschedule', at: T0 - MIN })).error.code).toBe(ErrorCode.InvalidParams);
  });

  it('snapshot_orders_ringing_first', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    await b.call('reminders.create', { title: 'Plus tard', at: T0 + 30 * MIN, prealertMin: 0 });
    await b.call('reminders.create', { title: 'Bientôt', at: T0 + 2 * MIN, prealertMin: 0 });
    const late = (await b.call('reminders.create', { title: 'Dans une heure', at: T0 + 60 * MIN, prealertMin: 0 })).result.id;
    await b.call('reminders.act', { id: late, action: 'reschedule', at: T0 + MIN });
    await advance(MIN + 1);
    const snap = panelSnapshotSchema.parse((await b.call('panel.snapshot')).result);
    expect(snap.reminders.map((r) => [r.title, r.state])).toEqual([
      ['Dans une heure', 'ringing'],
      ['Bientôt', 'scheduled'],
      ['Plus tard', 'scheduled'],
    ]);
    // The ring reached the core as a card, then as the spoken template.
    expect(dailyEvents(b)).toContainEqual(expect.objectContaining({ kind: 'alert', alert: expect.objectContaining({ id: `reminder:${late}` }) }));
    expect(spoken(b)).toContainEqual({ text: 'Rappel : Dans une heure.' });
  });

  it('panel_changed_after_each_mutation', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    const step = async (method: string, params: object) => {
      const n = panelChanges(b);
      const res = await b.call(method, params);
      expect(res.error).toBeUndefined();
      expect(panelChanges(b)).toBeGreaterThan(n);
      return res.result;
    };
    const { id } = await step('reminders.create', { title: 'R', at: T0 + 60 * MIN });
    await step('reminders.act', { id, action: 'snooze', minutes: 10 });
    const task = await step('tasks.add', { title: 'Acheter du pain' });
    await step('tasks.update', { id: task.id, status: 'done' });
    await step('tasks.remove', { id: task.id });
    await step('notify.dnd', { until: T0 + 30 * MIN });
    // Ids and actors only, never a title.
    const audit = b.ctx.db!.raw.prepare("SELECT actor, action, payload_json FROM audit_log WHERE action LIKE 'task.%' OR action LIKE 'reminder.%'").all() as {
      actor: string;
      action: string;
      payload_json: string;
    }[];
    expect(audit.map((r) => r.action)).toEqual(['reminder.created', 'reminder.acted', 'task.added', 'task.updated', 'task.removed']);
    expect(audit.every((r) => r.actor === 'user' && !r.payload_json.includes('pain') && !r.payload_json.includes('"R"'))).toBe(true);
  });

  it('tasks_list_cut_to_100', async () => {
    const b = brain();
    await ready(b);
    for (let i = 0; i < 105; i++) insertTask(b.ctx.db!, { title: `t${i}`, createdBy: 'user' }, T0 + i);
    expect((await b.call('tasks.list', { status: 'open' })).result.items).toHaveLength(100);
    expect(panelSnapshotSchema.parse((await b.call('panel.snapshot')).result).tasks).toHaveLength(50);
  });

  it('dnd_persisted_and_sent_again_on_ready', async () => {
    fakeClock();
    const path = join(tmp(), 'ifa.db');
    const b = brain();
    expect((await b.init(path)).result).toEqual({ ok: true });
    await b.call('notify.dnd', { until: T0 + 30 * MIN });
    expect(getSetting(b.ctx.db!, 'notify.dnd_until')).toBe(T0 + 30 * MIN);
    expect((await b.call('panel.snapshot')).result.dnd).toEqual({ until: T0 + 30 * MIN, auto: null });
    // The same core asks again (reconnect): the state is sent again.
    const n = dailyEvents(b).filter((e) => e.kind === 'dnd').length;
    await b.init(path);
    await until(() => dailyEvents(b).filter((e) => e.kind === 'dnd').length > n, 'dnd resent');
    // A new brain on the same database restores it.
    const c = brain();
    await c.init(path);
    await until(() => dailyEvents(c).some((e) => e.kind === 'dnd' && e.dnd.until === T0 + 30 * MIN), 'dnd restored');
  });

  it('tap_toggles_do_not_disturb', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    await b.call('settings.set', { key: 'triggers.taps', value: [{ id: 'dnd', pattern: { count: 3, side: 'any' }, action: { kind: 'builtin', id: 'dnd_toggle' } }] });
    await b.call('settings.set', { key: 'triggers.taps_enabled', value: true });
    expect((await b.call('triggers.fire', { source: 'tap', ruleId: 'dnd' })).result).toEqual({ ok: true });
    // On for an hour, like the panel's « pendant 1 h ».
    expect((await b.call('panel.snapshot')).result.dnd).toEqual({ until: T0 + 60 * MIN, auto: null });
    await advance(2_000);
    expect((await b.call('triggers.fire', { source: 'tap', ruleId: 'dnd' })).result).toEqual({ ok: true });
    expect((await b.call('panel.snapshot')).result.dnd).toEqual({ until: null, auto: null });
    expect(getSetting(b.ctx.db!, 'notify.dnd_until')).toBeNull();
  });

  it('power_sleep_pauses_wake_reconciles', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    const { id } = (await b.call('reminders.create', { title: 'Sortir le chien', at: T0 + MIN, prealertMin: 0 })).result;
    notify(b, 'system.power', { state: 'sleep', at: T0 });
    await tick();
    await advance(10 * MIN);
    expect(dailyEvents(b).some((e) => e.kind === 'alert')).toBe(false);
    expect(getReminder(b.ctx.db!, id)!.state).toBe('scheduled');
    notify(b, 'system.power', { state: 'wake', at: T0 + 10 * MIN });
    await until(() => dailyEvents(b).some((e) => e.kind === 'alert'), 'ring after wake');
    const alerts = dailyEvents(b).filter((e) => e.kind === 'alert');
    expect(alerts).toHaveLength(1);
    expect(alerts[0].alert).toMatchObject({ id: `reminder:${id}`, type: 'reminder', late: true });
  });

  it('unverified_answer_acts_only_on_the_pending_reminder', async () => {
    fakeClock();
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([]) } });
    await ready(b);
    // No question pending: an unverified « oui » does nothing.
    await b.call('voice.utterance', { text: 'oui', lang: 'fr', at: T0, unverified: true });
    const { id } = (await b.call('reminders.create', { title: 'Appeler la banque', at: T0 + MIN, prealertMin: 0 })).result;
    await advance(MIN + 1);
    expect(getReminder(b.ctx.db!, id)!.state).toBe('ringing');
    await advance(10 * MIN);
    expect(spoken(b).at(-1)).toEqual({ text: 'Appeler la banque : c’est fait ?', listenAfter: true });
    await b.call('voice.utterance', { text: 'C’est fait', lang: 'fr', at: T0 + 12 * MIN, unverified: true });
    expect(getReminder(b.ctx.db!, id)!.state).toBe('done');
    // Never a turn.
    expect(b.events).toEqual([]);
    expect(b.created).toEqual([]);
  });

  it('unverified_stop_silences_current_ring', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    const recurrence = { freq: 'daily', interval: 1 };
    const { id } = (await b.call('reminders.create', { title: 'Médicament', at: T0 + MIN, prealertMin: 0, recurrence })).result;
    await advance(MIN + 1);
    await advance(10 * MIN);
    expect(spoken(b).at(-1)).toEqual({ text: 'Médicament : c’est fait ?', listenAfter: true });
    await b.call('voice.utterance', { text: 'Stop', lang: 'fr', at: T0 + 12 * MIN, unverified: true });
    expect(dailyEvents(b)).toContainEqual({ kind: 'alert_closed', id: `reminder:${id}`, reason: 'dismissed' });
    const replies = spoken(b).length;
    const alerts = dailyEvents(b).filter((e) => e.kind === 'alert').length;
    await advance(30 * MIN);
    // No follow-up for this occurrence; the card stays ringing in the panel.
    expect(spoken(b)).toHaveLength(replies);
    expect(dailyEvents(b).filter((e) => e.kind === 'alert')).toHaveLength(alerts);
    expect(getReminder(b.ctx.db!, id)!.state).toBe('ringing');
    const snap = panelSnapshotSchema.parse((await b.call('panel.snapshot')).result);
    expect(snap.reminders).toContainEqual(expect.objectContaining({ id, state: 'ringing' }));
    const audit = b.ctx.db!.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'reminder.acted'").all() as { payload_json: string }[];
    expect(audit.map((r) => JSON.parse(r.payload_json))).toEqual([{ id, action: 'silence' }]);
    // The next occurrence still rings.
    await advance(24 * 60 * MIN);
    expect(getReminder(b.ctx.db!, id)!).toMatchObject({ state: 'ringing', dueAt: T0 + MIN + 24 * 60 * MIN });
    expect(dailyEvents(b).filter((e) => e.kind === 'alert').length).toBeGreaterThan(alerts);
  });

  it('ui_click_cancels_the_pending_question', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    const { id } = (await b.call('reminders.create', { title: 'Appeler la banque', at: T0 + MIN, prealertMin: 0 })).result;
    await advance(MIN + 1);
    await advance(10 * MIN);
    expect(spoken(b).at(-1)).toEqual({ text: 'Appeler la banque : c’est fait ?', listenAfter: true });
    await b.call('reminders.act', { id, action: 'reschedule', at: T0 + 24 * 60 * MIN });
    await b.call('voice.utterance', { text: 'C’est fait', lang: 'fr', at: T0 + 12 * MIN, unverified: true });
    expect(getReminder(b.ctx.db!, id)!).toMatchObject({ state: 'scheduled', dueAt: T0 + 24 * 60 * MIN });
  });

  it('ui_create_respects_active_cap', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    const daily = b.ctx.daily!;
    for (let i = 0; i < 500; i++) daily.createReminder({ title: `r${i}`, at: T0 + 60 * MIN, createdBy: 'agent', speechUnsafe: false, turnId: null });
    expect((await b.call('reminders.create', { title: 'Encore', at: T0 + 60 * MIN })).error.code).toBe(ErrorCode.InvalidParams);
    expect(() => daily.createReminder({ title: 'Encore', at: T0 + 60 * MIN, createdBy: 'agent', speechUnsafe: false, turnId: null })).toThrow(
      TooManyRemindersError,
    );
    expect(daily.listReminders('active', 1000)).toHaveLength(500);
  });

  it('snooze_and_max_repeats_follow_settings', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    await b.call('settings.set', { key: 'reminders.snooze_min', value: 30 });
    await b.call('settings.set', { key: 'reminders.max_repeats', value: 1 });
    const { id } = (await b.call('reminders.create', { title: 'Appeler la banque', at: T0 + MIN, prealertMin: 0 })).result;
    await advance(MIN + 1);
    await advance(10 * MIN);
    await b.call('voice.utterance', { text: 'plus tard', lang: 'fr', at: T0 + 11 * MIN, unverified: true });
    let row = getReminder(b.ctx.db!, id)!;
    expect(row).toMatchObject({ state: 'scheduled', dueAt: T0 + 11 * MIN + 1 + 30 * MIN });
    // Rings again, one follow-up (max_repeats 1), then silent.
    await advance(30 * MIN);
    expect(getReminder(b.ctx.db!, id)!.state).toBe('ringing');
    await advance(10 * MIN);
    expect(spoken(b).at(-1)).toEqual({ text: 'Appeler la banque : c’est fait ?', listenAfter: true });
    const replies = spoken(b).length;
    await advance(60 * MIN);
    expect(spoken(b)).toHaveLength(replies);
    expect(getReminder(b.ctx.db!, id)!).toMatchObject({ state: 'ringing', repeats: 1, nextFireAt: null });
    // « dans 10 minutes » means 10 minutes whatever snooze_min says.
    await b.call('settings.set', { key: 'reminders.max_repeats', value: null });
    await b.call('reminders.act', { id, action: 'snooze', minutes: 1 });
    await advance(MIN);
    await advance(10 * MIN);
    expect(spoken(b).at(-1)).toEqual({ text: 'Appeler la banque : c’est fait ?', listenAfter: true });
    const now = Date.now();
    await b.call('voice.utterance', { text: 'dans 10 minutes', lang: 'fr', at: now, unverified: true });
    row = getReminder(b.ctx.db!, id)!;
    expect(row).toMatchObject({ state: 'scheduled', dueAt: now + 10 * MIN });
  });

  it('timezone_change_reconciles_recurring_reminders', async () => {
    fakeClock();
    const before = process.env.TZ;
    process.env.TZ = 'Europe/Paris';
    try {
      const b = brain();
      await ready(b);
      const recurrence = { freq: 'daily', interval: 1 };
      const { id } = (await b.call('reminders.create', { title: 'Médicament', at: Date.UTC(2026, 9, 22, 6, 0), recurrence })).result;
      expect(getReminder(b.ctx.db!, id)!.tz).toBe('Europe/Paris');
      notify(b, 'system.timezone', { tz: 'Asia/Tokyo', at: T0 });
      await until(() => getReminder(b.ctx.db!, id)!.tz === 'Asia/Tokyo', 'rezoned');
      // Same wall-clock time (08:00), now in Tokyo.
      expect(getReminder(b.ctx.db!, id)!.dueAt).toBe(Date.UTC(2026, 9, 21, 23, 0));
    } finally {
      if (before === undefined) delete process.env.TZ;
      else process.env.TZ = before;
    }
  });

  it('restore_reminder_reconciles_the_scheduler', async () => {
    fakeClock();
    const b = brain();
    await ready(b);
    const daily = b.ctx.daily!;
    const row = daily.createReminder({ title: 'Rendez-vous', at: T0 + 2 * MIN, prealertMin: 0, createdBy: 'agent', speechUnsafe: false, turnId: 't1' });
    const cancelled = daily.actOnReminder(row.id, { action: 'cancel' }, 'agent')!;
    expect(daily.restoreReminder(row, cancelled.updatedAt, 'agent')).toBe(true);
    expect(daily.reminderForTask('none')).toBeNull();
    await advance(2 * MIN + 1);
    expect(getReminder(b.ctx.db!, row.id)!.state).toBe('ringing');
    // Written since: refused.
    expect(daily.restoreReminder(row, cancelled.updatedAt, 'agent')).toBe(false);
    const audit = b.ctx.db!.raw.prepare("SELECT actor FROM audit_log WHERE action = 'reminder.restored'").all();
    expect(audit).toEqual([{ actor: 'agent' }]);
  });

  it('agent_turn_appears_as_job_and_ends', async () => {
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const text = 'quelle heure est-il maintenant, et dis-moi aussi si je dois partir bientôt pour le rendez-vous';
    const cloud = new FakeModel([callTools({ name: 'time_now', args: {} }), async () => (await gate, say('Il est 9 h.') as never)]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text, trigger: 'text' })).result;
    await until(() => cloud.calls >= 2, 'second model call');
    const during = panelSnapshotSchema.parse((await b.call('panel.snapshot')).result);
    expect(during.jobs).toEqual([expect.objectContaining({ kind: 'agent_turn', label: text.slice(0, 60).trim(), state: 'running' })]);
    expect(during.actions).toEqual([expect.objectContaining({ tool: 'time_now', status: 'ok' })]);
    release();
    await until(finished(b, turnId), 'end of turn');
    await tick();
    expect((await b.call('panel.snapshot')).result.jobs).toEqual([]);
  });

  it('feed_keeps_latest_20_in_memory_only', async () => {
    const feed = new ActionFeed(() => {});
    for (let i = 0; i < 25; i++) feed.record({ at: i, tool: 'time_now', summary: `s${i}\n`, status: 'ok' });
    const latest = feed.latest();
    expect(latest).toHaveLength(20);
    expect(latest[0]).toEqual({ at: 24, tool: 'time_now', summary: 's24', status: 'ok' });
    expect(latest.at(-1)!.at).toBe(5);

    const path = join(tmp(), 'ifa.db');
    const cloud = new FakeModel([callTools({ name: 'time_now', args: {} }), say('Il est 9 h.')]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await b.init(path);
    await b.call('settings.set', { key: 'models.roles', value: ECO });
    const { turnId } = (await b.call('agent.ask', { text: 'heure ?', trigger: 'text' })).result;
    await until(finished(b, turnId), 'end of turn');
    expect((await b.call('panel.snapshot')).result.actions).toHaveLength(1);
    // A new brain on the same database starts with an empty feed.
    const c = brain();
    await c.init(path);
    expect((await c.call('panel.snapshot')).result.actions).toEqual([]);
  });

  it('recap_feedback_writes_mute_rule', async () => {
    const b = brain();
    await ready(b);
    const entry = { id: 'e1', sourceId: 'gmail', category: 'newsletter' as const, title: 't', from: 'Élodie Martin', at: T0, detail: null };
    insertRecap(b.ctx.db!, { id: 'r1', createdAt: T0, since: T0 - 1, until: T0, entries: [entry], spoken: 's', sources: [] });
    expect((await b.call('recap.feedback', { recapId: 'r1', entryId: 'e1', mute: 'sender' })).result).toEqual({ ok: true });
    expect((await b.call('recap.feedback', { recapId: 'r1', entryId: 'e1', mute: 'category' })).result).toEqual({ ok: true });
    expect((await b.call('recap.feedback', { recapId: 'r1', entryId: 'nope', mute: 'source' })).result).toEqual({ ok: false });
    expect(listRules(b.ctx.db!).map((r) => [r.senderKey, r.category, r.origin])).toEqual([
      ['elodie martin', null, 'user'],
      [null, 'newsletter', 'user'],
    ]);
  });

  it('recap_run_answers_at_once_then_recap_ready_and_get', async () => {
    const b = brain();
    await ready(b);
    expect((await b.call('recap.get')).result).toEqual({ recap: null });
    const { id } = (await b.call('recap.run')).result;
    await vi.waitFor(() => expect(dailyEvents(b)).toContainEqual({ kind: 'recap_ready', recapId: id }));
    const latest = (await b.call('recap.get')).result.recap;
    expect(latest).toMatchObject({ id, entries: [] });
    expect((await b.call('recap.get', { id })).result.recap).toEqual(latest);
    expect((await b.call('recap.get', { id: 'nope' })).result).toEqual({ recap: null });
  });

  it('recap_feedback_refuses_important_category', async () => {
    const b = brain();
    await ready(b);
    const cats = ['client', 'quote', 'invoice', 'proposal', 'awaiting_reply', 'urgent', 'event', 'other'] as const;
    const entries = cats.map((category, i) => ({ id: `e${i}`, sourceId: 'gmail', category, title: 't', from: 'Paul Durand', at: T0, detail: null }));
    insertRecap(b.ctx.db!, { id: 'r1', createdAt: T0, since: T0 - 1, until: T0, entries, spoken: 's', sources: [] });
    for (const e of entries) {
      expect((await b.call('recap.feedback', { recapId: 'r1', entryId: e.id, mute: 'category' })).result, e.category).toEqual({ ok: false });
    }
    expect(listRules(b.ctx.db!)).toEqual([]);
    // The sender of an important message can still be muted.
    expect((await b.call('recap.feedback', { recapId: 'r1', entryId: 'e0', mute: 'sender' })).result).toEqual({ ok: true });
  });

  it('recap_feedback_never_mutes_ifa_items', async () => {
    const b = brain();
    await ready(b);
    const reminder = { id: 'e1', sourceId: 'ifa', category: 'reminder' as const, title: 't', from: null, at: T0, detail: null };
    insertRecap(b.ctx.db!, { id: 'r1', createdAt: T0, since: T0 - 1, until: T0, entries: [reminder], spoken: 's', sources: [] });
    for (const mute of ['source', 'category', 'sender'] as const) {
      expect((await b.call('recap.feedback', { recapId: 'r1', entryId: 'e1', mute })).result, mute).toEqual({ ok: false });
    }
    expect(listRules(b.ctx.db!)).toEqual([]);
  });
});
