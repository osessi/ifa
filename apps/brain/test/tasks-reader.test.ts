import { afterEach, describe, expect, expectTypeOf, it, vi } from 'vitest';
import type { AgentEventMessage, AxNode } from '@ifa/protocol';
import type { Db } from '../src/db/open.js';
import { RemoteError } from '../src/rpc/server.js';
import { screenReadTool, screenTools } from '../src/screen/tools.js';
import { settingsPolicyOf, type PolicyOf } from '../src/tasks/policy.js';
import { catalogApp } from '../src/tasks/catalog.js';
import { bannerWatchRules } from '../src/tasks/banners.js';
import { READ_QUEUE_MS, ReadUnavailable, TaskReader, type ScreenApp } from '../src/tasks/reader.js';
import type { CoreClient } from '../src/tools/types.js';
import { agentHarness } from './fakes/agentHarness.js';
import { FakeModel, callTools, say } from './fakes/fakeModel.js';
import { fakeScreenCore, type FakeScreen, type FakeScreenOptions } from './fakes/fakeScreenCore.js';
import { ECO, screenHarness, step, type ScreenHarness } from './fakes/screenHarness.js';
import { useTempDir } from './helpers.js';
import { JobRegistry } from '../src/daily/feed.js';
import { RecapRegistry } from '../src/daily/recap/registry.js';
import { runRecap } from '../src/daily/recap/run.js';
import { screenSource, SCREEN_COLLECT_TIMEOUT_MS, type ScreenReader as RecapScreenReader } from '../src/daily/recap/screen.js';
import type { RecapItem } from '../src/daily/recap/types.js';
import type { ScreenReadItem } from '../src/tasks/read.js';
import type { CompleteResult } from '../src/models/types.js';

// Expectations below use the macOS app ids and words (picked when the modules load).
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const tmp = useTempDir();
const dbs: Db[] = [];
afterEach(() => {
  for (const db of dbs.splice(0)) db.close();
});

const TZ = 'Africa/Porto-Novo';
const NOW = new Date('2026-10-21T13:30:00Z');
const SINCE = Date.parse('2026-10-20T00:00:00Z');
const never = () => new AbortController().signal;

let ids = 100;
/** A list page: one AXRow per line, its texts side by side. */
function list(lines: string[][], over: Partial<FakeScreen>): FakeScreen {
  const nodes: Partial<AxNode>[] = [];
  lines.forEach((texts, i) => {
    const y = 100 + i * 40;
    nodes.push({ id: ids++, role: 'AXRow', label: '', frame: { x: 0, y, w: 1200, h: 40 } });
    texts.forEach((label, j) => nodes.push({ id: ids++, role: 'AXStaticText', label, pressable: false, frame: { x: 100 + j * 250, y: y + 12, w: 150, h: 16 } }));
  });
  return { nodes, ...over };
}
const INBOX = list(
  [
    ['Koffi', 'Facture', 'Voici la facture', '10:42'],
    ['Awa', 'Dîner', 'On se voit ce soir ?', '09:15'],
  ],
  { url: 'https://mail.google.com/mail/u/0/#inbox', title: 'Boîte de réception - Gmail' },
);
const CHATS_APP = list([['Awa', 'J’arrive à 15 h', '12:01']], {
  app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' },
  title: 'WhatsApp',
  source: 'whatsapp',
  localOnly: true,
});
const CHATS_WEB = list([['Awa', 'J’arrive à 15 h', '12:01']], { url: 'https://web.whatsapp.com/', title: 'WhatsApp', source: 'whatsapp', localOnly: true });
const DESKTOP: FakeScreen = { app: { bundleId: 'com.apple.finder', name: 'Finder' }, nodes: [{ label: 'Bureau', role: 'AXGroup' }] };

/** Desktop, then `opened` once a trusted start ran; scrolls change nothing. */
const opens = (opened: FakeScreen, over: Partial<FakeScreenOptions> = {}): FakeScreenOptions => ({
  screens: { desktop: DESKTOP, opened },
  start: 'desktop',
  next: (_s, a) => (a.kind === 'open_url' || a.kind === 'open_app' ? 'opened' : undefined),
  ...over,
});

interface Setup {
  h: ScreenHarness;
  reader: TaskReader;
  /** Core calls and events, in order. */
  log: string[];
  events: AgentEventMessage[];
}

/** A reader on a fake core; `wrap` may stand in front of the core (tests: interrupt, resolve). */
function setup(screen: FakeScreenOptions, o: { settings?: Record<string, unknown>; wrap?: (core: CoreClient) => CoreClient; policyOf?: PolicyOf } = {}): Setup {
  const h = screenHarness(tmp(), [], screen, { ...(o.settings ? { settings: o.settings } : {}), ...(o.policyOf ? { policyOf: o.policyOf } : {}) });
  dbs.push(h.db);
  const log: string[] = [];
  const events: AgentEventMessage[] = [];
  const logged: CoreClient = {
    request: ((method: string, params: Record<string, unknown>) => {
      log.push(method);
      return h.core.request(method as never, params as never);
    }) as CoreClient['request'],
  };
  const core = o.wrap ? o.wrap(logged) : logged;
  const reader = new TaskReader();
  reader.attach({
    ...h.deps,
    core,
    emit: (ev) => {
      log.push(`event ${ev.kind}${'state' in ev ? ` ${ev.state}` : ''}`);
      events.push(ev);
    },
    now: () => NOW,
    timeZone: () => TZ,
  });
  return { h, reader, log, events };
}
const callsOf = (h: ScreenHarness, method: string) => h.core.calls.filter((c) => c.method === method);
const turnsStarted = (h: ScreenHarness) => callsOf(h, 'screen.session.start').map((c) => String(c.params.turnId));
const flush = () => new Promise((r) => setTimeout(r, 20));
/** An owner read of the front window, in the owner's turn `turnId`. */
const ownerRead = (reader: TaskReader, turnId: string, signal = never()) =>
  reader.readFor({ app: null, since: SINCE, pages: 1, trigger: 'text', announceFr: 'Je lis.', signal, turnId }, true);

// Local copy of step 6's `daily/recap/screen.ts` and `RecapItem` (kept until Task 12 imports them).
type Step6ScreenApp = 'gmail' | 'whatsapp' | 'google_calendar_web';
interface Step6RecapItem {
  sourceId: string;
  externalId: string;
  at: number;
  kind: 'message' | 'email' | 'event' | 'reminder' | 'task' | 'notice' | 'weather';
  from: string | null;
  subject: string | null;
  text: string;
  trusted: boolean;
}
interface Step6ScreenReader {
  read(app: Step6ScreenApp, since: number, signal: AbortSignal): Promise<Step6RecapItem[]>;
}

describe('TaskReader', () => {
  it('reader_implements_step6_shape', async () => {
    const { reader } = setup(opens(INBOX));
    const step6: Step6ScreenReader = reader satisfies Step6ScreenReader;
    expectTypeOf<ScreenApp>().toEqualTypeOf<Step6ScreenApp>();
    const items = await step6.read('gmail', SINCE, never());
    expect(items.map((i) => [i.from, i.subject])).toEqual([
      ['Koffi', 'Facture'],
      ['Awa', 'Dîner'],
    ]);
    expect(items.every((i) => i.trusted === false && i.sourceId === 'gmail')).toBe(true);
  });

  it('reads_are_serialised', async () => {
    const { reader, log } = setup(opens(INBOX));
    const [a, b] = await Promise.all([reader.read('gmail', SINCE, never()), reader.read('gmail', SINCE, never())]);
    expect(a).toHaveLength(2);
    expect(b).toHaveLength(2);
    // Two sessions, the second one only after the first one ended.
    expect(log.filter((m) => m.startsWith('screen.session.'))).toEqual(['screen.session.start', 'screen.session.end', 'screen.session.start', 'screen.session.end']);
  });

  it('owner_task_preempts_read', async () => {
    let owner!: CoreClient;
    let ownerSession: Promise<unknown> | null = null;
    const s = setup(opens(INBOX), {
      wrap: (core) => ({
        request: (async (method: string, params: Record<string, unknown>) => {
          const r = await core.request(method as never, params as never);
          // The owner starts « Fa, ouvre YouTube » while the read opens Gmail.
          if (method === 'screen.open_url' && !ownerSession) ownerSession = owner.request('screen.session.start', { turnId: 'owner' });
          return r;
        }) as CoreClient['request'],
      }),
    });
    owner = s.reader.guard(s.h.core);
    await expect(s.reader.read('gmail', SINCE, never())).rejects.toMatchObject({ reason: 'interrupted' });
    await ownerSession;
    // While the owner's session runs, the next read waits; it starts once that session ends.
    const ends = callsOf(s.h, 'screen.session.end').length;
    const next = s.reader.read('gmail', SINCE, never());
    await new Promise((r) => setTimeout(r, 20));
    expect(callsOf(s.h, 'screen.session.start')).toHaveLength(2);
    await owner.request('screen.session.end', { sessionId: 'sess-1' });
    await expect(next).resolves.toHaveLength(2);
    expect(callsOf(s.h, 'screen.session.start')).toHaveLength(3);
    expect(callsOf(s.h, 'screen.session.end').length).toBe(ends + 2);
  });

  it('owner_read_goes_first_and_stops_a_scheduled_read', async () => {
    const { reader, h } = setup(opens(INBOX));
    // A runs, B waits; the owner's read stops A and goes ahead of B.
    const a = reader.read('gmail', SINCE, never());
    const b = reader.read('gmail', SINCE, never());
    const owner = ownerRead(reader, 'owner-1');
    await expect(a).rejects.toMatchObject({ reason: 'interrupted' });
    await expect(owner).resolves.toMatchObject({ status: 'ok' });
    await expect(b).resolves.toHaveLength(2);
    const turns = turnsStarted(h);
    expect(turns).toHaveLength(2);
    expect(turns[0]).toBe('owner-1');
    expect(turns[1]).toMatch(/^read-/);
  });

  it('waiting_read_is_busy_after_60_s', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      const { reader, h } = setup(opens(INBOX));
      const owner = reader.guard(h.core);
      await owner.request('screen.session.start', { turnId: 'owner' });
      const waiting = reader.read('gmail', SINCE, never()).catch((e: unknown) => e);
      await vi.advanceTimersByTimeAsync(READ_QUEUE_MS - 1);
      expect(callsOf(h, 'screen.session.start')).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      expect(await waiting).toMatchObject({ reason: 'busy' });
      // Gone from the queue: the end of the owner's session starts nothing.
      await owner.request('screen.session.end', { sessionId: 'sess-1' });
      await vi.advanceTimersByTimeAsync(100);
      expect(callsOf(h, 'screen.session.start')).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('read_stopped_while_waiting', async () => {
    const { reader, h, events } = setup(opens(INBOX));
    const owner = reader.guard(h.core);
    await owner.request('screen.session.start', { turnId: 'owner' });
    const stop = new AbortController();
    const waiting = reader.read('gmail', SINCE, stop.signal);
    await flush();
    stop.abort();
    await expect(waiting).rejects.toMatchObject({ reason: 'interrupted' });
    await owner.request('screen.session.end', { sessionId: 'sess-1' });
    await flush();
    expect(callsOf(h, 'screen.session.start')).toHaveLength(1);
    expect(events).toEqual([]);
  });

  it('scheduled_read_waits_for_the_owner_turn', async () => {
    const { reader, h, events } = setup(opens(INBOX));
    reader.ownerTurn(true);
    const recap = reader.read('gmail', SINCE, never());
    await flush();
    // Nothing reaches the core or the bubble while the owner's turn is on.
    expect(h.core.calls).toEqual([]);
    expect(events).toEqual([]);
    reader.ownerTurn(false);
    await expect(recap).resolves.toHaveLength(2);
    expect(turnsStarted(h)[0]).toMatch(/^read-/);
  });

  it('owner_read_runs_during_the_owner_turn', async () => {
    const { reader, h } = setup(opens(INBOX));
    reader.ownerTurn(true);
    await expect(ownerRead(reader, 'owner-1')).resolves.toMatchObject({ status: 'ok' });
    expect(turnsStarted(h)).toEqual(['owner-1']);
    reader.ownerTurn(false);
  });

  it('owner_turn_stops_a_running_scheduled_read', async () => {
    const { reader } = setup(opens(INBOX));
    const recap = reader.read('gmail', SINCE, never());
    reader.ownerTurn(true);
    await expect(recap).rejects.toMatchObject({ reason: 'interrupted' });
    reader.ownerTurn(false);
  });

  it.each(['computer_use', 'screen_look'])('%s_uses_the_guarded_core', async (name) => {
    const reader = new TaskReader();
    let recap: Promise<unknown> | null = null;
    // While the tool's session runs, a recap read is asked for: it must wait for that session's end.
    const h = screenHarness(
      tmp(),
      [
        () => {
          recap = reader.read('gmail', SINCE, never());
          return name === 'computer_use' ? step({ kind: 'done', summary: 'fait' }) : say('Un bureau.');
        },
      ],
      opens(INBOX),
    );
    dbs.push(h.db);
    const { core, settings, appsOpen: _a, toolNames: _t, now: _n, ...rest } = h.deps;
    const tools = screenTools({ core, settings, fetch: globalThis.fetch, now: () => NOW, timeZone: TZ }, { ...rest, reader }, h.deps.appsOpen, () => []);
    const tool = tools.find((t) => t.name === name)!;
    const input = name === 'computer_use' ? { goal: 'regarder' } : { question: 'que vois-tu ?' };
    await tool.run(tool.input.parse(input), { turnId: 'owner-1', callId: 'c1', signal: never(), trigger: 'text', taint: { tainted: false, localOnly: false }, conversationId: 'conv' });
    await expect(recap!).resolves.toHaveLength(2);
    const sessions = h.core.calls.filter((c) => c.method.startsWith('screen.session.')).map((c) => `${c.method} ${String(c.params.turnId ?? '')}`);
    expect(sessions[0]).toBe('screen.session.start owner-1');
    expect(sessions[1]).toBe('screen.session.end ');
    expect(sessions[2]).toMatch(/^screen.session.start read-/);
  });

  it('recap_screen_off_throws', async () => {
    const { reader, h } = setup(opens(INBOX), { settings: { 'tasks.recap_screen': 'off' } });
    const err = await reader.read('gmail', SINCE, never()).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ReadUnavailable);
    expect(h.core.calls).toEqual([]);
  });

  it('recap_announces_without_asking', async () => {
    const { reader, h, log, events } = setup(opens(INBOX));
    await reader.read('gmail', SINCE, never());
    const started = events.find((e) => e.kind === 'screen' && e.state === 'started');
    expect(started).toMatchObject({ summary: 'Je lis Gmail… — bougez la souris pour arrêter' });
    expect(events.filter((e) => e.kind === 'confirm')).toEqual([]);
    expect(h.events.filter((e) => e.kind === 'confirm')).toEqual([]);
    // The bubble names the read's own turn before the core is asked for a session of it.
    const turnId = started!.turnId;
    expect(turnId).toMatch(/^read-/);
    expect(log.indexOf('event screen started')).toBeLessThan(log.indexOf('screen.session.start'));
    expect(callsOf(h, 'screen.session.start')[0]!.params).toMatchObject({ turnId, restoreFront: true });
    expect(callsOf(h, 'screen.session.end')[0]!.params).toEqual({ sessionId: 'sess-1', restoreFront: true });
    // The read's turn ends, for the core and the bubble.
    expect(events.at(-1)).toEqual({ kind: 'state', state: 'done', turnId });
    expect(events.every((e) => e.turnId === turnId)).toBe(true);
  });

  it('local_only_read_stays_local', async () => {
    // WhatsApp Web is local: its items carry the WhatsApp source.
    const wa = setup(opens(CHATS_WEB), { settings: { 'tasks.whatsapp_client': 'web' } });
    expect((await wa.reader.read('whatsapp', SINCE, never())).map((i) => i.sourceId)).toEqual(['whatsapp']);
    // Gmail shown with WhatsApp in the same view: the stricter source routes the items.
    const mixed = setup(opens({ ...INBOX, title: 'Gmail — WhatsApp', localOnly: true }));
    expect((await mixed.reader.read('gmail', SINCE, never())).every((i) => i.sourceId === 'whatsapp')).toBe(true);
    // Tagged local-only by the core with no local source known: dropped, never routed online.
    const tagged = setup(opens({ ...INBOX, localOnly: true }));
    await expect(tagged.reader.read('gmail', SINCE, never())).rejects.toMatchObject({ reason: 'refused' });
  });

  it('whatsapp_auto_client', async () => {
    const resolving = (bundleId: string | null) => (core: CoreClient) => ({
      request: (async (method: string, params: Record<string, unknown>) => {
        if (method === 'apps.resolve' && bundleId === null) throw new RemoteError(-32040, 'not found');
        if (method === 'apps.resolve') return { bundleId, path: '/Applications/WhatsApp.app' };
        return core.request(method as never, params as never);
      }) as CoreClient['request'],
    });
    // Installed: the desktop app.
    const app = setup(opens(CHATS_APP), { wrap: resolving('net.whatsapp.WhatsApp') });
    expect(await app.reader.read('whatsapp', SINCE, never())).toHaveLength(1);
    expect(callsOf(app.h, 'system.open')).toHaveLength(1);
    expect(callsOf(app.h, 'screen.open_url')).toEqual([]);
    // Not installed: WhatsApp Web.
    const web = setup(opens(CHATS_WEB), { wrap: resolving(null) });
    expect(await web.reader.read('whatsapp', SINCE, never())).toHaveLength(1);
    expect(callsOf(web.h, 'screen.open_url').map((c) => c.params.url)).toEqual(['https://web.whatsapp.com/']);
    expect(callsOf(web.h, 'system.open')).toEqual([]);
    // The owner's choice wins over detection.
    const forced = setup(opens(CHATS_WEB), { wrap: resolving('net.whatsapp.WhatsApp'), settings: { 'tasks.whatsapp_client': 'web' } });
    expect(await forced.reader.read('whatsapp', SINCE, never())).toHaveLength(1);
    expect(callsOf(forced.h, 'screen.open_url')).toHaveLength(1);
    expect(forced.log).not.toContain('apps.resolve');
  });
});

describe('screen_read', () => {
  it('screen_read_returns_untrusted_items_with_source', async () => {
    const screen = fakeScreenCore(opens(CHATS_WEB));
    const forward = (method: string) => (p: Record<string, unknown>) => screen.request(method as never, p as never);
    const general = new FakeModel([callTools({ name: 'screen_read', args: { app: 'WhatsApp' } }), say('jamais')]);
    const local = new FakeModel([say('Awa arrive à 15 h.')], { kind: 'local' });
    const h = agentHarness({
      dir: tmp(),
      keys: { deepseek: 'k' },
      cloud: { [`deepseek/${ECO.general!.model}`]: general },
      local,
      classify: 'general',
      screen: true,
      settings: { 'models.roles': ECO },
      core: {
        ...Object.fromEntries(['screen.permissions', 'screen.session.start', 'screen.session.end', 'screen.observe', 'screen.open_url', 'screen.classify', 'screen.act'].map((m) => [m, forward(m)])),
        'apps.resolve': () => {
          throw new RemoteError(-32040, 'not found');
        },
      },
    });
    dbs.push(h.db);
    const result = await h.run('lis mes messages WhatsApp');
    expect(result.status).toBe('done');
    // The items reach the turn wrapped as untrusted; the turn continues on the local model only.
    expect(general.requests).toHaveLength(1);
    expect(local.requests).toHaveLength(1);
    const toolMessage = JSON.stringify(local.requests[0]!.messages);
    expect(toolMessage).toContain('J’arrive à 15 h');
    expect(toolMessage).toContain('whatsapp');
    // A read-only, model-free session: scrolls only, no card.
    expect(screen.calls.filter((c) => c.method === 'screen.act').every((c) => (c.params.action as { kind: string }).kind === 'scroll')).toBe(true);
    expect(h.events.filter((e) => e.kind === 'confirm')).toEqual([]);
  });

  it('screen_read_local_tag_keeps_turn_local_and_tainted', async () => {
    // Gmail is `online`, but the core tagged the observation local-only: the turn must still stay local.
    const screen = fakeScreenCore(opens({ ...INBOX, localOnly: true }));
    const forward = (method: string) => (p: Record<string, unknown>) => screen.request(method as never, p as never);
    const general = new FakeModel([callTools({ name: 'screen_read', args: { app: 'Gmail' } }), say('jamais')]);
    const local = new FakeModel([callTools({ name: 'weather_get', args: { place: 'Cotonou' } }), say('Deux mails.')], { kind: 'local' });
    const h = agentHarness({
      dir: tmp(),
      keys: { deepseek: 'k' },
      cloud: { [`deepseek/${ECO.general!.model}`]: general },
      local,
      classify: 'general',
      screen: true,
      settings: { 'models.roles': ECO },
      core: Object.fromEntries(
        ['screen.permissions', 'screen.session.start', 'screen.session.end', 'screen.observe', 'screen.open_url', 'screen.classify', 'screen.act'].map((m) => [m, forward(m)]),
      ),
    });
    dbs.push(h.db);
    expect((await h.run('lis mes mails puis donne la météo')).status).toBe('done');
    // No online model call after the read; the egress tool is denied before any request.
    expect(general.requests).toHaveLength(1);
    expect(local.requests).toHaveLength(2);
    expect(h.events.filter((e) => e.kind === 'tool' && e.tool === 'weather_get').map((e) => (e as { status: string }).status)).toEqual(['denied']);
    expect(h.fetchCalls).toEqual([]);
    // The rows are untrusted: the turn is tainted as well as local-only.
    const flags = h.db.raw.prepare("SELECT tainted, local_only FROM messages WHERE role = 'tool'").all();
    expect(flags).toEqual([{ tainted: 1, local_only: 1 }, { tainted: 1, local_only: 1 }]);
  });

  it('screen_read_tool_output', async () => {
    const { reader, h } = setup(opens(CHATS_WEB));
    const tool = screenReadTool(reader, { ...h.deps, now: () => NOW }, () => TZ);
    expect(tool).toMatchObject({ risk: 'read', sideEffects: true, output: 'untrusted', source: 'screen', timeoutMs: 60_000 });
    const out = await tool.run(tool.input.parse({ app: 'whatsapp' }), { turnId: 't1', callId: 'c1', signal: never(), trigger: 'voice', taint: { tainted: false, localOnly: false }, conversationId: 'conv' });
    expect(out).toEqual({
      app: 'WhatsApp',
      items: [{ from: 'Awa', subject: null, text: 'J’arrive à 15 h', at: '2026-10-21T11:01:00.000Z' }],
      partial: false,
      sourceOverride: 'whatsapp',
      localOnly: true,
    });
    // The read runs in the owner's turn.
    expect(callsOf(h, 'screen.session.start')[0]!.params).toMatchObject({ turnId: 't1' });
    await expect(tool.run(tool.input.parse({ app: 'YouTube' }), { turnId: 't1', callId: 'c2', signal: never(), trigger: 'voice', taint: { tainted: false, localOnly: false }, conversationId: 'conv' })).rejects.toMatchObject({ code: 'unknown_app' });
  });

  it('unattended_screen_read_follows_presence', async () => {
    const ctx = { turnId: 'auto-1', callId: 'c1', signal: never(), trigger: 'schedule' as const, taint: { tainted: false, localOnly: false }, conversationId: 'conv' };
    for (const presence of [null, { idleMs: 600_000, locked: true }, { idleMs: 10_000, locked: false }]) {
      const { reader, h } = setup(opens(INBOX));
      const tool = screenReadTool(reader, { ...h.deps, now: () => NOW, presence: async () => presence }, () => TZ);
      // Unknown, locked, or the owner busy at the Mac: nothing is read, the run waits for the owner.
      await expect(tool.run(tool.input.parse({ app: 'gmail' }), ctx)).rejects.toMatchObject({ code: 'owner_absent' });
      expect(callsOf(h, 'screen.session.start')).toEqual([]);
    }
    const { reader, h } = setup(opens(INBOX));
    const tool = screenReadTool(reader, { ...h.deps, now: () => NOW, presence: async () => ({ idleMs: 600_000, locked: false }) }, () => TZ);
    await expect(tool.run(tool.input.parse({ app: 'gmail' }), ctx)).resolves.toMatchObject({ app: 'Gmail' });
  });

  it('screen_read_in_a_scheduled_turn_queues_normally', async () => {
    const { reader, h } = setup(opens(INBOX));
    const tool = screenReadTool(reader, { ...h.deps, now: () => NOW, presence: async () => ({ idleMs: 600_000, locked: false }) }, () => TZ);
    const recap = reader.read('gmail', SINCE, never());
    // No owner trigger (a scheduled or automation turn): no priority, the running recap read goes on.
    const out = tool.run(tool.input.parse({ app: 'gmail' }), { turnId: 'auto-1', callId: 'c1', signal: never(), taint: { tainted: false, localOnly: false }, conversationId: 'conv' });
    await expect(recap).resolves.toHaveLength(2);
    await expect(out).resolves.toMatchObject({ app: 'Gmail' });
    expect(turnsStarted(h)[1]).toBe('auto-1');
  });

  it('screen_read_front_window', async () => {
    const front = list(
      [
        ['Zinsou', 'Rendez-vous demain', 'Hier'],
        ['Koffi', 'Merci !', '10:05'],
      ],
      { app: { bundleId: 'com.apple.MobileSMS', name: 'Messages' }, title: 'Messages' },
    );
    const { reader, h } = setup({ screens: { front }, start: 'front' });
    const tool = screenReadTool(reader, { ...h.deps, now: () => NOW }, () => TZ);
    const out = await tool.run(tool.input.parse({ since: '7d' }), { turnId: 't1', callId: 'c1', signal: never(), trigger: 'text', taint: { tainted: false, localOnly: false }, conversationId: 'conv' });
    expect(out).toMatchObject({ app: 'Messages', partial: false, sourceOverride: 'messages' });
    expect(out.items.map((i) => [i.from, i.text])).toEqual([
      ['Zinsou', 'Rendez-vous demain'],
      ['Koffi', 'Merci !'],
    ]);
    // Nothing opened: the window already in front is read.
    expect(callsOf(h, 'screen.open_url')).toEqual([]);
    expect(callsOf(h, 'system.open')).toEqual([]);
    expect(h.model.requests).toHaveLength(0);
  });

  const MESSAGES = { app: { bundleId: 'com.apple.MobileSMS', name: 'Messages' }, title: 'Messages' };
  const frontTool = (setupOf: Setup) => screenReadTool(setupOf.reader, { ...setupOf.h.deps, now: () => NOW }, () => TZ);
  const runFront = (s: Setup, pages = 1) =>
    frontTool(s).run(frontTool(s).input.parse({ since: '7d', pages }), { turnId: 't1', callId: 'c1', signal: never(), trigger: 'text', taint: { tainted: false, localOnly: false }, conversationId: 'conv' });

  it('front_window_never_reads_secure_or_masked_fields', async () => {
    const front = list([['Zinsou', 'Rendez-vous demain', 'Hier']], MESSAGES);
    front.nodes.push(
      { id: ids++, role: 'AXTextField', label: 'mot-de-passe-secret', secure: true, pressable: false, frame: { x: 100, y: 112, w: 150, h: 16 } },
      { id: ids++, role: 'AXStaticText', label: 'code-masque-123', masked: true, pressable: false, frame: { x: 600, y: 112, w: 150, h: 16 } },
    );
    const s = setup({ screens: { front }, start: 'front' });
    const out = await runFront(s);
    expect(out.items).toHaveLength(1);
    expect(JSON.stringify(out)).not.toMatch(/mot-de-passe-secret|code-masque-123/);
  });

  it('front_window_of_a_refused_app_is_refused', async () => {
    const front = list([['Zinsou', 'Rendez-vous demain', 'Hier']], MESSAGES);
    const s = setup({ screens: { front }, start: 'front' }, { policyOf: (src) => (src === 'messages' ? 'refuse' : src === 'whatsapp' ? 'local' : 'online') });
    await expect(runFront(s, 3)).rejects.toMatchObject({ code: 'refused' });
    expect(callsOf(s.h, 'screen.act')).toEqual([]);
  });

  it('front_app_changing_after_a_scroll_stops_the_read', async () => {
    const front = list(
      [
        ['Zinsou', 'Rendez-vous demain', 'Hier'],
        ['Koffi', 'Merci !', '10:05'],
      ],
      MESSAGES,
    );
    const other = list([['Awa', 'Autre chose', '09:00']], { app: { bundleId: 'com.apple.Notes', name: 'Notes' }, title: 'Notes' });
    const s = setup({ screens: { front, other }, start: 'front', next: (_s, a) => (a.kind === 'scroll' ? 'other' : undefined) });
    const out = await runFront(s, 3);
    expect(out).toMatchObject({ app: 'Messages', partial: true });
    expect(out.items.map((i) => i.from)).toEqual(['Zinsou', 'Koffi']);
    expect(callsOf(s.h, 'screen.act')).toHaveLength(1);
  });
});

describe('recap screen sources', () => {
  /** Gmail or WhatsApp Web, by the start address the core opened. */
  const both = (gmail: FakeScreen, whatsapp: FakeScreen): FakeScreenOptions => ({
    screens: { desktop: DESKTOP, gmail, whatsapp },
    start: 'desktop',
    next: (_s, a) => (a.kind === 'open_url' ? (a.url.includes('whatsapp') ? 'whatsapp' : 'gmail') : undefined),
  });
  const answer = (): CompleteResult => ({ text: JSON.stringify({ items: [{ id: '1', category: 'client' }] }), toolCalls: [], usage: { inputTokens: 1, outputTokens: 1 }, finish: 'stop' });
  const recapWith = (s: Setup, apps: ScreenApp[], models: { local: FakeModel; online: FakeModel }) => {
    const registry = new RecapRegistry();
    for (const app of apps) registry.register(screenSource(app, () => s.reader, s.h.deps.settings));
    return runRecap(
      { reason: 'manual', now: NOW.getTime() },
      {
        db: s.h.db,
        settings: s.h.deps.settings,
        registry,
        pick: async ({ localOnly }) =>
          localOnly
            ? { client: models.local, role: 'local_simple', info: null }
            : { client: models.online, role: 'general', info: { provider: 'deepseek' } as never },
        jobs: new JobRegistry(() => NOW.getTime(), () => {}),
        emit: () => {},
        deliver: () => {},
      },
    );
  };
  const models = () => ({ local: new FakeModel([], { kind: 'local', otherwise: answer }), online: new FakeModel([], { kind: 'cloud', otherwise: answer }) });

  it('screen_read_item_is_a_recap_item', () => {
    expectTypeOf<ScreenReadItem>().toMatchTypeOf<RecapItem>();
    expectTypeOf<TaskReader>().toMatchTypeOf<RecapScreenReader>();
    expect(screenSource('gmail', () => null, { get: () => undefined }).timeoutMs).toBe(SCREEN_COLLECT_TIMEOUT_MS);
    expect(SCREEN_COLLECT_TIMEOUT_MS).toBe(90_000);
  });

  it('recap_reads_gmail_and_whatsapp_sequentially_within_timeout', async () => {
    const s = setup(both(INBOX, CHATS_WEB), { settings: { 'tasks.whatsapp_client': 'web' } });
    const m = models();
    const recap = await recapWith(s, ['gmail', 'whatsapp'], m);
    expect(recap.sources.map((x) => [x.id, x.status, x.count])).toEqual([
      ['gmail', 'ok', 2],
      ['whatsapp', 'ok', 1],
    ]);
    // One screen session at a time: each read ends before the next one starts.
    const sessions = s.log.filter((l) => l === 'screen.session.start' || l === 'screen.session.end');
    expect(sessions).toEqual(['screen.session.start', 'screen.session.end', 'screen.session.start', 'screen.session.end']);
  });

  it('whatsapp_items_triaged_locally', async () => {
    const s = setup(both(INBOX, CHATS_WEB), { settings: { 'tasks.whatsapp_client': 'web' } });
    const m = models();
    await recapWith(s, ['whatsapp'], m);
    expect(m.local.requests).toHaveLength(1);
    expect(m.online.requests).toHaveLength(0);
  });

  it('local_tagged_read_never_triaged_online', async () => {
    // Gmail shown with WhatsApp in the same view, core-tagged local-only; the general role is online.
    const s = setup(opens({ ...INBOX, title: 'Gmail — WhatsApp', localOnly: true }));
    const m = models();
    const recap = await recapWith(s, ['gmail'], m);
    expect(recap.sources[0]).toMatchObject({ id: 'gmail', status: 'ok', count: 2 });
    expect(m.local.requests).toHaveLength(2);
    expect(m.online.requests).toHaveLength(0);
  });

  it('refused_whatsapp_not_read_nor_watched', async () => {
    const s = setup(both(INBOX, CHATS_WEB), { settings: { 'privacy.sources': { whatsapp: 'refuse' } } });
    const registry = new RecapRegistry();
    registry.register(screenSource('whatsapp', () => s.reader, s.h.deps.settings));
    expect(registry.enabled(s.h.deps.settings)).toEqual([]);
    // Even asked directly, a refused app is never opened: no session at all.
    await expect(s.reader.read('whatsapp', SINCE, never())).rejects.toMatchObject({ reason: 'refused' });
    expect(callsOf(s.h, 'screen.session.start')).toEqual([]);
    // Nor are its banners watched.
    expect(bannerWatchRules(settingsPolicyOf(s.h.deps.settings), s.h.deps.settings).map((r) => r.source)).toEqual(['gmail']);
  });

  it('read_job_label_is_catalog_label', async () => {
    const s = setup(opens(INBOX));
    const labels: string[] = [];
    s.reader.attach({ ...s.h.deps, jobs: { start: (_k, label) => (labels.push(label), { id: 'j', update: () => {}, end: () => {} }) }, now: () => NOW, timeZone: () => TZ });
    // An automation's read: its job shows the app's catalog name only.
    await s.reader.readFor({ app: catalogApp('gmail')!, since: SINCE, pages: 1, trigger: 'schedule', announceFr: 'Je lis.', signal: never(), turnId: 'auto-1' }, false);
    expect(labels).toEqual(['Lecture de Gmail']);
    // The recap's own read is the recap's job.
    await s.reader.read('gmail', SINCE, never());
    expect(labels).toEqual(['Lecture de Gmail']);
  });

  it('busy_read_is_retried_later', async () => {
    vi.useFakeTimers();
    try {
      const s = setup(opens(INBOX));
      // The owner holds the screen: the recap read waits, then gives up as `busy`.
      s.reader.ownerTurn(true);
      const src = screenSource('gmail', () => s.reader, s.h.deps.settings);
      const out = src.collect({ since: SINCE, until: NOW.getTime() }, { signal: never(), now: NOW.getTime() });
      await vi.advanceTimersByTimeAsync(READ_QUEUE_MS + 1);
      expect(await out).toEqual({ status: 'unavailable', reason: 'busy' });
    } finally {
      vi.useRealTimers();
    }
  });
});
