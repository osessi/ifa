import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AgentEventMessage, AutomationSchedule, EventCondition, QuietSignals } from '@ifa/protocol';
import { openConversation } from '../src/agent/conversation.js';
import type { ScheduledParams, ScheduledResult } from '../src/agent/service.js';
import { MAX_RUNS_PER_DAY } from '../src/daily/automations.js';
import type { Notice } from '../src/daily/notices.js';
import { insertRun } from '../src/daily/repo.js';
import { DailyService } from '../src/daily/service.js';
import { localToEpoch } from '../src/daily/time.js';
import { openDatabase } from '../src/db/open.js';
import { ConfirmBroker } from '../src/legba/confirm.js';
import { gate } from '../src/legba/gate.js';
import { loadPolicy } from '../src/legba/policy.js';
import { applyPreset } from '../src/models/roles.js';
import { setSetting } from '../src/settings/store.js';
import { createRegistry, settingsFromDb, toolErrorOf, type AnyToolSpec } from '../src/tools/registry.js';
import type { CoreClient, ToolCtx } from '../src/tools/types.js';
import { eventTurn, type SystemEvent } from '../src/triggers/events.js';
import { agentHarness } from './fakes/agentHarness.js';
import { FakeModel, callTools, say } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

// Expectations below use the macOS app ids and words (picked when the modules load).
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const tmp = useTempDir();
const PARIS = 'Europe/Paris';
const MIN = 60_000;
const HOUR = 60 * MIN;
const at = (local: string) => localToEpoch(local, PARIS);
const CALM: QuietSignals = { cameraInUse: false, fullscreen: false, recordingApp: null, micInUseByOther: false };
const OWNER = 'quand je reçois un mail de la comptable, résume-le-moi';
const DAILY_18: AutomationSchedule = { times: ['18:00'], date: null, repeat: { freq: 'daily', interval: 1 } };

const result = (over: Partial<ScheduledResult> = {}): ScheduledResult => ({
  status: 'done',
  text: 'La comptable demande la facture de mars.',
  speechUnsafe: true,
  localOnly: false,
  waiting: [],
  conversationId: 'conv-1',
  ...over,
});

class FakeAgent {
  readonly calls: ScheduledParams[] = [];
  runScheduled(o: ScheduledParams): Promise<ScheduledResult> {
    this.calls.push(o);
    return Promise.resolve(result());
  }
}

type Handler = (params: any) => unknown;

const opened: { close(): void }[] = [];
afterEach(() => {
  vi.useRealTimers();
  for (const o of opened.splice(0)) o.close();
});

function setup(nowLocal: string, o: { settings?: Record<string, unknown>; core?: Record<string, Handler> } = {}) {
  vi.useFakeTimers({ now: at(nowLocal) });
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  setSetting(db, 'recap.enabled', false);
  for (const [k, v] of Object.entries(o.settings ?? {})) setSetting(db, k, v);
  const notes: { method: string; params: any }[] = [];
  const requests: { method: string; params: any }[] = [];
  const server = {
    notify: (method: string, params: unknown) => notes.push({ method, params }),
    request: async (method: string, params: any) => {
      requests.push({ method, params });
      const h = o.core?.[method];
      if (h) return h(params);
      if (method === 'system.quiet') return CALM;
      if (method === 'events.watch') return { ok: true, folders: params.folders.map((path: string) => ({ path, ok: true })) };
      throw new Error(`unexpected ${method}`);
    },
  };
  const settings = settingsFromDb(db);
  const service = new DailyService({ db, server: server as never, settings, now: () => Date.now(), timeZone: () => PARIS });
  opened.push({
    close: () => {
      service.close();
      db.close();
    },
  });
  const agent = new FakeAgent();
  service.configureAutomations(agent);
  service.start();
  const reg = createRegistry({ core: server as unknown as CoreClient, fetch, settings, now: () => new Date(Date.now()), timeZone: PARIS, automations: service });
  const on = (cond: EventCondition, title = 'Mails comptable') => service.createAutomation({ title, instruction: OWNER, schedule: null, on: cond, turnId: 't' });
  const runs = (id: string) => db.raw.prepare('SELECT status FROM automation_runs WHERE automation_id = ? ORDER BY rowid').all(id) as { status: string }[];
  const watches = () => requests.filter((r) => r.method === 'events.watch').map((r) => r.params);
  return { db, service, agent, notes, requests, reg, on, runs, watches };
}

const settle = async () => {
  for (let i = 0; i < 20; i++) await vi.advanceTimersByTimeAsync(0);
};

let seq = 0;
const notice = (over: Partial<Notice> = {}): Notice => ({
  id: `n${++seq}`,
  source: 'gmail',
  at: Date.now(),
  importance: 'normal',
  title: 'Facture de mars',
  body: null,
  sender: 'La Comptable',
  speechUnsafe: true,
  ...over,
});
const GMAIL_COMPTABLE: EventCondition = { kind: 'notice', source: 'gmail', from: 'comptable', importantOnly: false };

const ctx = (over: Partial<ToolCtx> = {}): ToolCtx => ({ turnId: 't1', callId: 'c1', signal: new AbortController().signal, taint: { tainted: false, localOnly: false }, conversationId: 'conv', trigger: 'text', ownerText: OWNER, ...over });
async function create(reg: ReturnType<typeof setup>['reg'], args: unknown, c: ToolCtx = ctx()): Promise<any> {
  const spec = reg.get('automation_create')!;
  const input = spec.input.parse(args);
  const early = spec.precheck?.(input, { turnId: 't1', taint: { tainted: false, localOnly: false } });
  if (early) return { error: early.code };
  try {
    return await spec.run(input, c);
  } catch (e) {
    return toolErrorOf(e);
  }
}

describe('event automations', () => {
  it('notice_runs_automation_with_event_trigger', async () => {
    const { service, agent, on, runs } = setup('2026-10-21T10:00');
    const a = on(GMAIL_COMPTABLE);
    await service.submitNotice(notice());
    await settle();
    expect(agent.calls).toHaveLength(1);
    expect(agent.calls[0]).toMatchObject({ automationId: a.id, instruction: OWNER, event: { kind: 'notice', notice: { source: 'gmail' } } });
    expect(runs(a.id)).toEqual([{ status: 'done' }]);
    // Another sender: nothing.
    await service.submitNotice(notice({ sender: 'La banque' }));
    await settle();
    expect(agent.calls).toHaveLength(1);
  });

  it('refused_source_notice_starts_nothing', async () => {
    const { service, agent, on } = setup('2026-10-21T10:00', { settings: { 'privacy.sources': { gmail: 'refuse' } } });
    on(GMAIL_COMPTABLE);
    await service.submitNotice(notice());
    await settle();
    expect(agent.calls).toHaveLength(0);
  });

  it('notice_storm_one_run_per_cooldown', async () => {
    const { service, agent, on, runs, db } = setup('2026-10-21T10:00');
    const a = on(GMAIL_COMPTABLE);
    for (let i = 0; i < 50; i++) {
      await service.submitNotice(notice());
      await vi.advanceTimersByTimeAsync(1_000);
    }
    await settle();
    expect(agent.calls).toHaveLength(1);
    // One `missed` row for the whole window.
    expect(runs(a.id).map((r) => r.status)).toEqual(['done', 'missed']);
    const audit = db.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'automation.run'").all() as { payload_json: string }[];
    expect(audit.some((r) => JSON.parse(r.payload_json).reason === 'cooldown')).toBe(true);
    // After the cooldown (default 10 min) it runs again.
    await vi.advanceTimersByTimeAsync(10 * MIN);
    await service.submitNotice(notice());
    await settle();
    expect(agent.calls).toHaveLength(2);
  });

  it('own_app_open_does_not_retrigger', async () => {
    const { service, agent, on } = setup('2026-10-21T10:00');
    on({ kind: 'app_opened', bundleId: 'com.figma.Desktop', name: 'Figma' }, 'Figma');
    service.systemEvent({ kind: 'app_opened', bundleId: 'com.figma.Desktop', at: Date.now(), ownAction: true });
    await settle();
    expect(agent.calls).toHaveLength(0);
    service.systemEvent({ kind: 'app_opened', bundleId: 'com.figma.Desktop', at: Date.now(), ownAction: false });
    await settle();
    expect(agent.calls).toHaveLength(1);
  });

  it('asleep_events_dropped', async () => {
    const { service, agent, on } = setup('2026-10-21T10:00');
    on({ kind: 'app_opened', bundleId: 'com.figma.Desktop', name: 'Figma' }, 'Figma');
    const wake = on({ kind: 'power', state: 'wake' }, 'Réveil');
    await service.power('sleep', Date.now());
    service.systemEvent({ kind: 'app_opened', bundleId: 'com.figma.Desktop', at: Date.now(), ownAction: false });
    await settle();
    expect(agent.calls).toHaveLength(0);
    await service.power('wake', Date.now());
    await settle();
    expect(agent.calls.map((c) => c.automationId)).toEqual([wake.id]);
  });

  it('daily_cap_shared_with_schedules', async () => {
    const { service, agent, on, runs, db } = setup('2026-10-21T10:00');
    const a = on(GMAIL_COMPTABLE);
    for (let i = 0; i < MAX_RUNS_PER_DAY; i++) {
      insertRun(db, { id: `old-${i}`, automationId: 'other', scheduledAt: Date.now() - HOUR, status: 'done', endedAt: Date.now() - HOUR });
      db.raw.prepare('UPDATE automation_runs SET started_at = ? WHERE id = ?').run(Date.now() - HOUR, `old-${i}`);
    }
    await service.submitNotice(notice());
    await settle();
    expect(agent.calls).toHaveLength(0);
    expect(runs(a.id).map((r) => r.status)).toEqual(['missed']);
  });

  it('watch_list_follows_active_automations', async () => {
    const { service, on, watches } = setup('2026-10-21T10:00');
    const a = on({ kind: 'app_opened', bundleId: 'com.figma.Desktop', name: 'Figma' }, 'Figma');
    await settle();
    expect(watches().at(-1)).toEqual({ apps: ['com.figma.Desktop'], folders: [] });
    service.setAutomationState(a.id, 'paused', 'user');
    await settle();
    expect(watches().at(-1)).toEqual({ apps: [], folders: [] });
    service.setAutomationState(a.id, 'active', 'user');
    await settle();
    expect(watches().at(-1)).toEqual({ apps: ['com.figma.Desktop'], folders: [] });
    service.removeAutomation(a.id, 'user');
    await settle();
    expect(watches().at(-1)).toEqual({ apps: [], folders: [] });
  });

  it('create_on_event_requires_click_and_owner', async () => {
    const { db, reg } = setup('2026-10-21T10:00');
    vi.useRealTimers();
    const events: AgentEventMessage[] = [];
    const broker = new ConfirmBroker((e) => events.push(e));
    const spec = reg.get('automation_create')! as AnyToolSpec;
    const pending = gate(
      { turnId: 't', callId: 'c', spec, input: { title: 'Mails comptable', on: { kind: 'notice', app: 'Gmail', from: 'comptable' } }, trigger: 'text', tainted: false, ownerText: OWNER },
      { db, policy: loadPolicy(db), broker, core: { request: async () => ({}) } as unknown as CoreClient },
    );
    await new Promise((r) => setImmediate(r));
    const confirm = events.find((e) => e.kind === 'confirm') as Extract<AgentEventMessage, { kind: 'confirm' }>;
    expect(confirm.summary).toContain('quand un mail de « comptable » arrive');
    expect(confirm.summary).toContain('résume-le-moi');
    broker.answer(confirm.requestId, false);
    expect(await pending).toEqual({ verdict: 'refused' });
    // Never from an event or a schedule turn.
    for (const trigger of ['event', 'schedule'] as const) {
      expect(await create(reg, { title: 'x', on: { kind: 'power', state: 'wake' } }, ctx({ trigger }))).toMatchObject({ error: 'owner_only' });
    }
  });

  it('on_and_times_exclusive', async () => {
    const { reg } = setup('2026-10-21T10:00');
    expect(await create(reg, { title: 'x', times: ['18:00'], repeat: { freq: 'daily' }, on: { kind: 'power', state: 'wake' } })).toEqual({ error: 'on_and_times' });
    expect(await create(reg, { title: 'x' })).toEqual({ error: 'no_trigger' });
    expect(await create(reg, { title: 'x', on: { kind: 'app_opened' } })).toEqual({ error: 'invalid_on' });
    const ok = await create(reg, { title: 'Réveil', on: { kind: 'power', state: 'wake' } });
    expect(ok).toMatchObject({ when_fr: 'au réveil du Mac' });
  });

  it('notice_app_and_app_opened_resolved', async () => {
    const { reg, service } = setup('2026-10-21T10:00', {
      core: {
        'apps.resolve': (p) => {
          if (p.name === 'Figma') return { bundleId: 'com.figma.Desktop', path: '/Applications/Figma.app' };
          if (p.name === 'Messages') return { bundleId: 'com.apple.MobileSMS', path: '/System/Applications/Messages.app' };
          throw new Error('not found');
        },
      },
    });
    expect(await create(reg, { title: 'Figma', on: { kind: 'app_opened', app: 'Figma' } })).toMatchObject({ when_fr: 'quand vous ouvrez Figma' });
    expect(await create(reg, { title: 'WA', on: { kind: 'notice', app: 'WhatsApp', importantOnly: true } })).toMatchObject({ when_fr: 'quand un message WhatsApp important arrive' });
    expect(await create(reg, { title: 'X', on: { kind: 'app_opened', app: 'Inconnue' } })).toMatchObject({ error: 'unknown_app' });
    expect(await create(reg, { title: 'Y', on: { kind: 'notice', app: 'Figma' } })).toMatchObject({ error: 'unknown_app' });
    expect(service.listAutomations().map((a) => a.on)).toContainEqual({ kind: 'app_opened', bundleId: 'com.figma.Desktop', name: 'Figma' });
  });

  it('notice_only_from_watched_banner_sources', async () => {
    const { reg, db, service } = setup('2026-10-21T10:00');
    // No banner reader for Mail or Messages: such an automation would never fire.
    expect(await create(reg, { title: 'Mail', on: { kind: 'notice', app: 'Mail' } })).toMatchObject({ error: 'notice_unavailable' });
    expect(await create(reg, { title: 'SMS', on: { kind: 'notice', app: 'Messages' } })).toMatchObject({ error: 'notice_unavailable' });
    // Banners switched off, or a refused source: not watched.
    setSetting(db, 'tasks.banners', { gmail: false });
    expect(await create(reg, { title: 'G', on: { kind: 'notice', app: 'Gmail' } })).toMatchObject({ error: 'notice_not_watched' });
    setSetting(db, 'privacy.sources', { whatsapp: 'refuse' });
    expect(await create(reg, { title: 'W', on: { kind: 'notice', app: 'WhatsApp' } })).toMatchObject({ error: 'notice_not_watched' });
    expect(service.listAutomations()).toEqual([]);
  });

  it('event_automation_refuses_a_standing_send', async () => {
    const { reg, service } = setup('2026-10-21T10:00');
    const out = await create(reg, { title: 'G', on: { kind: 'notice', app: 'Gmail' }, sends: { app: 'WhatsApp', recipient: 'Awa', text: 'Reçu' } });
    expect(out).toMatchObject({ error: 'send_needs_schedule' });
    expect(service.listAutomations()).toEqual([]);
  });

  it('reply_never_spoken_verbatim', async () => {
    const { service, notes, on } = setup('2026-10-21T10:00');
    on(GMAIL_COMPTABLE);
    await service.submitNotice(notice());
    await settle();
    const spoken = notes.filter((n) => n.method === 'voice.reply').map((n) => String(n.params.text));
    expect(spoken.some((t) => t.includes('facture de mars'))).toBe(false);
  });

  it('file_added_runs_with_filename_untrusted', async () => {
    const { service, agent, reg } = setup('2026-10-21T10:00', {
      // As the core does (`Folders::watch` expands `~`, tested there): the accepted path comes back resolved.
      core: { 'events.watch': (p) => ({ ok: true, folders: p.folders.map((path: string) => ({ path: path.replace(/^~(?=\/)/, '/Users/me'), ok: true })) }) },
    });
    const out = await create(reg, { title: 'Factures', on: { kind: 'file_added', folder: '~/Factures', pattern: '*.pdf' } });
    expect(out).toMatchObject({ when_fr: 'quand un fichier « *.pdf » arrive dans Factures' });
    // Stored as the core accepted it (the resolved path), so its events match.
    service.systemEvent({ kind: 'file_added', folder: '/Users/me/Factures', name: 'mars.pdf', at: Date.now(), ownAction: false });
    await settle();
    expect(agent.calls).toHaveLength(1);
    const turn = eventTurn('Factures', 'renomme-le', agent.calls[0]!.event!);
    expect(turn.source).toBe('filename');
    expect(turn.text).toContain('mars.pdf');
  });

  it('guarded_folder_needs_pick_no_prompt', async () => {
    const { reg, requests, service } = setup('2026-10-21T10:00', {
      core: { 'events.watch': (p) => ({ ok: true, folders: p.folders.map((path: string) => ({ path, ok: false, reason: 'needs_pick' })) }) },
    });
    const out = await create(reg, { title: 'Téléchargements', on: { kind: 'file_added', folder: '~/Downloads' } });
    expect(out).toMatchObject({ error: 'folder_needs_pick' });
    expect(out.message).toContain('Réglages › Déclencheurs');
    // Only the watch question reached the core: no pick, no probe (the start's send-grant sync aside).
    expect(new Set(requests.map((r) => r.method).filter((m) => m !== 'system.quiet' && m !== 'grants.sync'))).toEqual(new Set(['events.watch']));
    expect(service.listAutomations()).toEqual([]);
  });

  it('access_denied_keeps_automation_off', async () => {
    const answer = { reason: 'access_denied' };
    const { reg, service, on } = setup('2026-10-21T10:00', {
      core: { 'events.watch': (p) => ({ ok: true, folders: p.folders.map((path: string) => ({ path, ok: false, ...answer })) }) },
    });
    expect(await create(reg, { title: 'Docs', on: { kind: 'file_added', folder: '~/Documents' } })).toMatchObject({ error: 'folder_access_denied' });
    expect(service.listAutomations()).toEqual([]);
    // Revoked later: the active one is paused.
    const a = on({ kind: 'file_added', folder: '/Users/me/Factures', pattern: null }, 'Factures');
    service.folderDenied('/Users/me/Factures/');
    expect(service.listAutomations().find((r) => r.id === a.id)!.state).toBe('paused');
  });

  it('refused_place_rejected', async () => {
    const { reg } = setup('2026-10-21T10:00', {
      core: { 'events.watch': (p) => ({ ok: true, folders: p.folders.map((path: string) => ({ path, ok: false, reason: 'other_apps_data' })) }) },
    });
    expect(await create(reg, { title: 'Mail', on: { kind: 'file_added', folder: '~/Library/Mail' } })).toMatchObject({ error: 'folder_refused' });
  });

  it('owner_absent_turns_get_a_fresh_conversation', () => {
    const db = openDatabase(join(tmp(), 'conv.db'), KEY_A);
    opened.push(db);
    const owner = openConversation(db, { trigger: 'text', now: 1_000 }).id;
    db.raw.prepare('UPDATE conversations SET last_at = ? WHERE id = ?').run(1_000, owner);
    const ev1 = openConversation(db, { trigger: 'event', now: 2_000 });
    const ev2 = openConversation(db, { trigger: 'event', now: 3_000 });
    expect(ev1.history).toEqual([]);
    expect(ev1.id).not.toBe(ev2.id);
    expect(ev1.id).not.toBe(owner);
    // The owner's next turn never continues an event's conversation.
    db.raw.prepare('UPDATE conversations SET last_at = ? WHERE id = ?').run(5_000, ev2.id);
    const conv = db.raw.prepare('SELECT trigger FROM conversations WHERE id = ?').get(ev2.id) as { trigger: string };
    expect(conv.trigger).toBe('event');
    const next = openConversation(db, { trigger: 'text', now: 6_000 }).id;
    expect([ev1.id, ev2.id]).not.toContain(next);
  });
});

describe('calendar automations', () => {
  const SOON: EventCondition = { kind: 'calendar_soon', minutesBefore: 10, titleMatch: null };
  const event = (id: string, start: string, title = 'Dentiste') => ({ id, title, start: at(start), end: at(start) + HOUR, allDay: false, location: 'Cotonou', calendar: 'Perso' });

  function calendar(nowLocal: string, events: () => ReturnType<typeof event>[], settings: Record<string, unknown> = {}) {
    return setup(nowLocal, {
      settings: { 'calendar.sources': ['macos'], ...settings },
      core: { 'calendar.status': () => ({ status: 'granted' }), 'calendar.events': () => ({ events: events() }) },
    });
  }

  it('calendar_soon_fires_once_per_event', async () => {
    const { agent, on, service } = calendar('2026-10-21T09:30', () => [event('e1', '2026-10-21T10:00')]);
    on(SOON, 'Lieu');
    await settle();
    await vi.advanceTimersByTimeAsync(19 * MIN);
    await settle();
    expect(agent.calls).toHaveLength(0);
    await vi.advanceTimersByTimeAsync(MIN);
    await settle();
    expect(agent.calls).toHaveLength(1);
    expect(agent.calls[0]!.event).toMatchObject({ kind: 'calendar_soon', title: 'Dentiste', origin: 'calendar' });
    await service.power('wake', Date.now());
    await settle();
    await vi.advanceTimersByTimeAsync(5 * MIN);
    await settle();
    expect(agent.calls).toHaveLength(1);
  });

  it('calendar_soon_uses_single_timer', async () => {
    const { on, service } = calendar('2026-10-21T08:00', () => [event('e1', '2026-10-21T10:00')]);
    service.createReminder({ title: 'Appeler', at: at('2026-10-21T15:00'), createdBy: 'user', speechUnsafe: false, turnId: null });
    service.createAutomation({ title: 'Mails', instruction: 'tous les jours à 18 h', schedule: DAILY_18, turnId: 't' });
    on(SOON, 'Lieu');
    await settle();
    expect(vi.getTimerCount()).toBe(1);
  });

  it('moved_event_reschedules_cancelled_dropped', async () => {
    let list = [event('e1', '2026-10-21T10:00'), event('e2', '2026-10-21T11:00', 'Banque')];
    const { agent, on, service } = calendar('2026-10-21T09:00', () => list);
    on(SOON, 'Lieu');
    await settle();
    // Moved to 12:00, and the 11:00 one cancelled.
    list = [event('e1', '2026-10-21T12:00')];
    await service.power('unlock', Date.now());
    await settle();
    await vi.advanceTimersByTimeAsync(2 * HOUR + 30 * MIN);
    await settle();
    expect(agent.calls).toHaveLength(0);
    await vi.advanceTimersByTimeAsync(20 * MIN);
    await settle();
    expect(agent.calls).toHaveLength(1);
    expect((agent.calls[0]!.event as Extract<SystemEvent, { kind: 'calendar_soon' }>).startAt).toBe(at('2026-10-21T12:00'));
  });

  it('calendar_refused_policy_blocks_condition', async () => {
    const { reg, on, service, db } = calendar('2026-10-21T09:00', () => [], {});
    const a = on(SOON, 'Lieu');
    setSetting(db, 'privacy.sources', { calendar: 'refuse' });
    expect(await create(reg, { title: 'Lieu', on: { kind: 'calendar_soon', minutesBefore: 10 } })).toMatchObject({ error: 'calendar_unavailable' });
    // The active one is paused at the next read.
    await service.power('wake', Date.now());
    await settle();
    expect(service.listAutomations().find((r) => r.id === a.id)!.state).toBe('paused');
  });

  it('no_calendar_source_blocks_condition', async () => {
    const { reg } = setup('2026-10-21T09:00');
    expect(await create(reg, { title: 'Lieu', on: { kind: 'calendar_soon', minutesBefore: 10 } })).toMatchObject({ error: 'calendar_unavailable' });
  });

  it('google_web_source_never_triggers_a_screen_read', async () => {
    const { reg, requests } = setup('2026-10-21T09:00', { settings: { 'calendar.sources': ['google_web'] } });
    expect(await create(reg, { title: 'Lieu', on: { kind: 'calendar_soon', minutesBefore: 10 } })).toMatchObject({ when_fr: '10 min avant chaque rendez-vous' });
    await vi.advanceTimersByTimeAsync(3 * HOUR);
    await settle();
    expect(requests.some((r) => r.method.startsWith('screen.') || r.method.startsWith('calendar.'))).toBe(false);
  });
});

describe('event turn', () => {
  const ECO = applyPreset('economique');
  const GENERAL = `deepseek/${ECO.general!.model}`;
  const ev: SystemEvent = {
    kind: 'notice',
    notice: { id: 'n1', source: 'gmail', at: 1, importance: 'normal', title: 'Rappel', body: null, sender: 'La Comptable', speechUnsafe: true },
  };

  it('notice_content_is_untrusted_and_taints', async () => {
    const model = new FakeModel([callTools({ name: 'reminder_create', args: { text: 'Payer', at: '2030-01-01T10:00' } }), say('Fait.')]);
    const h = agentHarness({ dir: tmp(), keys: { deepseek: 'k' }, cloud: { [GENERAL]: model }, local: null, classify: 'general', settings: { 'models.roles': ECO }, onConfirm: () => ({ approved: true }) });
    opened.push(h.db);
    const t = eventTurn('Mails comptable', OWNER, ev);
    const res = await h.run(t.text, { trigger: 'event', untrustedSource: t.source! });
    expect(h.events.some((e: AgentEventMessage) => e.kind === 'confirm')).toBe(false);
    expect(res.waiting.map((w) => w.tool)).toEqual(['reminder_create']);
    expect(JSON.stringify(model.requests[1]!.messages)).toContain('owner_absent');
  });

  it('calendar_local_policy_makes_run_local_only', async () => {
    const local = new FakeModel([say('Rendez-vous à Cotonou.')], { kind: 'local' });
    const h = agentHarness({ dir: tmp(), local, classify: 'simple', settings: { 'privacy.sources': { calendar: 'local' } } });
    opened.push(h.db);
    // The web calendar follows the native calendar's policy.
    const t = eventTurn('Lieu', 'rappelle-moi le lieu', { kind: 'calendar_soon', eventKey: 'k', title: 'Dentiste', location: 'Cotonou', startAt: 1, origin: 'google_calendar_web' });
    const res = await h.run(t.text, { trigger: 'event', untrustedSource: t.source! });
    expect(res).toMatchObject({ status: 'done', localOnly: true });
  });
});
