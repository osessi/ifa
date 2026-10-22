import { join } from 'node:path';
import type { DailyEvent, ImportanceCategory, QuietSignals, Recap } from '@ifa/protocol';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import { JobRegistry } from '../src/daily/feed.js';
import type { TriageModel } from '../src/daily/models.js';
import { RECAP_CARD_BODY_FR, RECAP_CARD_TITLE_FR } from '../src/daily/phrases.fr.js';
import { RecapRegistry } from '../src/daily/recap/registry.js';
import { runRecap, type RecapRunDeps } from '../src/daily/recap/run.js';
import type { ScreenApp, ScreenReader } from '../src/daily/recap/screen.js';
import type { RecapItem, RecapSource } from '../src/daily/recap/types.js';
import { endSession, getRecap, insertNotice, insertRecap, insertRule, insertRun, startSession } from '../src/daily/repo.js';
import { automationsSource } from '../src/daily/recap/automations.js';
import { noticesSource } from '../src/daily/recap/notices.js';
import { DailyService, RECAP_RETRY_MS } from '../src/daily/service.js';
import { ReadUnavailable } from '../src/tasks/reader.js';
import type { CompleteRequest, CompleteResult } from '../src/models/types.js';
import { setSetting } from '../src/settings/store.js';
import { recapNowTool } from '../src/tools/recap.js';
import { settingsFromDb } from '../src/tools/registry.js';
import type { ToolDeps } from '../src/tools/types.js';
import { FakeModel } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const H = 3_600_000;
const T0 = Date.parse('2026-10-22T08:00:00Z');
const CALM: QuietSignals = { cameraInUse: false, fullscreen: false, recordingApp: null, micInUseByOther: false };

let db: Db | undefined;
afterEach(() => {
  db?.close();
  db = undefined;
  vi.restoreAllMocks();
});
const fresh = () => (db = openDatabase(join(tmp(), 'ifa.db'), KEY_A));

const source = (id: string, collect: RecapSource['collect']): RecapSource => ({ id, kind: 'internal', labelFr: id, collect });
const item = (o: Partial<RecapItem> & { subject: string }): RecapItem => ({
  sourceId: 'gmail',
  externalId: `x:${o.subject}`,
  at: T0 - H,
  kind: 'email',
  from: 'Marie Dupont',
  text: o.subject,
  trusted: false,
  ...o,
});

function runDeps(d: Db, sources: RecapSource[], over: Partial<RecapRunDeps> = {}): RecapRunDeps & { events: DailyEvent[]; delivered: Recap[] } {
  const registry = new RecapRegistry();
  for (const s of sources) registry.register(s);
  const events: DailyEvent[] = [];
  const delivered: Recap[] = [];
  return {
    db: d,
    settings: settingsFromDb(d),
    registry,
    pick: async () => null,
    jobs: new JobRegistry(() => T0, () => {}),
    emit: (ev) => events.push(ev),
    deliver: async (r) => void delivered.push(r),
    events,
    delivered,
    ...over,
  };
}

const answer = (category: ImportanceCategory): CompleteResult => ({
  text: JSON.stringify({ items: [{ id: '1', category }] }),
  toolCalls: [],
  usage: { inputTokens: 1, outputTokens: 1 },
  finish: 'stop',
});
const contentOf = (req: CompleteRequest) => req.messages.map((m) => m.content).join('\n');
/** Classifies from a keyword; anything else is chit-chat. */
const keyword = (kind: 'local' | 'cloud') =>
  new FakeModel([], {
    kind,
    otherwise: (req) => answer(/facture/i.test(contentOf(req)) ? 'invoice' : /client/i.test(contentOf(req)) ? 'client' : /lettre/i.test(contentOf(req)) ? 'newsletter' : 'chit_chat'),
  });
const asModel = (client: FakeModel): TriageModel => ({ client, role: client.kind === 'local' ? 'local_simple' : 'general', info: null });

describe('runRecap', () => {
  it('window_since_last_recap_capped_72h', async () => {
    const d = fresh();
    const windows: { since: number; until: number }[] = [];
    const deps = runDeps(d, [source('probe', async (w) => (windows.push(w), { status: 'ok', items: [] }))]);
    const run = (now: number) => runRecap({ reason: 'manual', now }, deps);

    // Nothing before: 72 h back.
    await run(T0);
    expect(windows.at(-1)).toEqual({ since: T0 - 72 * H, until: T0 });
    // Since the last recap's end.
    await run(T0 + 10 * H);
    expect(windows.at(-1)).toEqual({ since: T0, until: T0 + 10 * H });
    // A session that ended later wins.
    endSession(d, startSession(d, T0 + 11 * H, 'launch'), T0 + 12 * H);
    await run(T0 + 13 * H);
    expect(windows.at(-1)).toEqual({ since: T0 + 12 * H, until: T0 + 13 * H });
    // Long ago: capped, at `recap.max_window_h` when set.
    await run(T0 + 200 * H);
    expect(windows.at(-1)!.since).toBe(T0 + 128 * H);
    setSetting(d, 'recap.max_window_h', 24);
    await run(T0 + 400 * H);
    expect(windows.at(-1)!.since).toBe(T0 + 376 * H);
    // Clock moved backwards: the window never starts after its end.
    await run(T0 + 300 * H);
    expect(windows.at(-1)).toEqual({ since: T0 + 300 * H, until: T0 + 300 * H });
  });

  it('slow_source_times_out_others_kept', async () => {
    const d = fresh();
    const deps = runDeps(
      d,
      [
        source('fast', async () => ({ status: 'ok', items: [item({ sourceId: 'fast', subject: 'Rapide', category: 'other' })] })),
        source('slow', () => new Promise(() => {})),
        source('broken', async () => {
          throw new Error('boom');
        }),
        source('off', async () => ({ status: 'unavailable', reason: 'needs_screen_control' })),
      ],
      { collectTimeoutMs: 30 },
    );
    const recap = await runRecap({ reason: 'manual', now: T0 }, deps);
    expect(recap.sources).toEqual([
      { id: 'fast', status: 'ok', reason: null, count: 1 },
      { id: 'slow', status: 'error', reason: 'timeout', count: 0 },
      { id: 'broken', status: 'error', reason: 'error', count: 0 },
      { id: 'off', status: 'unavailable', reason: 'needs_screen_control', count: 0 },
    ]);
    expect(recap.entries.map((e) => e.title)).toEqual(['Rapide']);
  });

  it('screen_source_has_its_own_deadline', async () => {
    const d = fresh();
    const late = (ms: number) => () => new Promise<{ status: 'ok'; items: RecapItem[] }>((r) => setTimeout(() => r({ status: 'ok', items: [] }), ms));
    const deps = runDeps(d, [{ ...source('screen', late(60)), timeoutMs: 500 }, source('plain', late(60))], { collectTimeoutMs: 20 });
    const recap = await runRecap({ reason: 'manual', now: T0 }, deps);
    expect(recap.sources.map((s) => [s.id, s.status, s.reason])).toEqual([
      ['screen', 'ok', null],
      ['plain', 'error', 'timeout'],
    ]);
  });

  it('rules_applied_after_triage_and_job_shown_while_running', async () => {
    const d = fresh();
    insertRule(d, { kind: 'mute', source: null, senderKey: null, category: 'newsletter', createdAt: T0, origin: 'user' });
    const jobs = new JobRegistry(() => T0, () => {});
    let seenJobs = 0;
    const deps = runDeps(
      d,
      [
        source('gmail', async () => {
          seenJobs = jobs.list().filter((j) => j.kind === 'recap').length;
          return { status: 'ok', items: [item({ subject: 'La lettre de la semaine' }), item({ subject: 'Votre facture' })] };
        }),
      ],
      { jobs, pick: async () => asModel(keyword('cloud')) },
    );
    const recap = await runRecap({ reason: 'manual', now: T0 }, deps);
    expect(recap.entries.map((e) => [e.title, e.category])).toEqual([['Votre facture', 'invoice']]);
    expect(seenJobs).toBe(1);
    expect(jobs.list()).toEqual([]);
    expect(deps.events).toContainEqual({ kind: 'recap_ready', recapId: recap.id });
    expect(deps.delivered.map((r) => r.id)).toEqual([recap.id]);
  });

  it('recap_audit_has_no_content', async () => {
    const d = fresh();
    const deps = runDeps(
      d,
      [source('gmail', async () => ({ status: 'ok', items: [item({ subject: 'Votre facture secrète', from: 'Élodie Martin', text: 'Montant confidentiel' })] }))],
      { pick: async () => ({ ...asModel(keyword('cloud')), info: { provider: 'deepseek' } as TriageModel['info'] }) },
    );
    const recap = await runRecap({ reason: 'session', now: T0 }, deps);
    const rows = d.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'recap.run'").all() as { payload_json: string }[];
    expect(rows).toHaveLength(1);
    expect(JSON.parse(rows[0]!.payload_json)).toEqual({
      id: recap.id,
      reason: 'session',
      sources: [{ id: 'gmail', status: 'ok', count: 1 }],
      important: 1,
      model: 'deepseek',
    });
    for (const w of ['facture', 'Élodie', 'Martin', 'confidentiel']) expect(rows[0]!.payload_json).not.toContain(w);
  });

  it('only_items_shown_are_marked_told', async () => {
    const d = fresh();
    // 95 important reminders first, then a run waiting for the owner, then 60 held notices (no model: untriaged).
    const reminders = Array.from({ length: 95 }, (_, i) => item({ sourceId: 'ifa', externalId: `reminder:r${i}`, subject: `Rappel ${i}`, category: 'reminder', kind: 'reminder', trusted: true }));
    for (let i = 0; i < 60; i++) {
      insertNotice(d, { id: `n${i}`, source: 'gmail', at: T0 - H - i * 1000, importance: 'important', title: `Avis ${i}`, body: null, sender: 'Awa', speechUnsafe: true, routed: 'held', recapId: null });
    }
    const daily = new DailyService({ db: d, server: { notify: () => true, request: async () => ({}) } as never, settings: settingsFromDb(d), now: () => T0 });
    const a = daily.createAutomation({ title: 'Mails du soir', instruction: 'lis mes mails', schedule: { times: ['18:00'], date: null, repeat: { freq: 'daily', interval: 1 } }, turnId: null });
    insertRun(d, { id: 'run-1', automationId: a.id, scheduledAt: T0 - 2 * H, status: 'waiting_owner', endedAt: T0 - 2 * H });
    insertRun(d, { id: 'run-2', automationId: a.id, scheduledAt: T0 - 3 * H, status: 'done', endedAt: T0 - 3 * H });
    const deps = runDeps(d, [source('ifa', async () => ({ status: 'ok', items: reminders })), noticesSource({ db: d, settings: settingsFromDb(d) }), automationsSource({ db: d })]);
    const recap = await runRecap({ reason: 'manual', now: T0 }, deps);
    daily.close();
    expect(recap.entries).toHaveLength(100);
    // The waiting run is important, so it is shown; the done one falls after the cut and stays for the next recap.
    expect(d.raw.prepare('SELECT id, recap_id FROM automation_runs ORDER BY id').all()).toEqual([
      { id: 'run-1', recap_id: recap.id },
      { id: 'run-2', recap_id: null },
    ]);
    const told = (d.raw.prepare('SELECT id FROM notices WHERE recap_id IS NOT NULL').all() as { id: string }[]).map((r) => r.id);
    const shownNotices = recap.entries.filter((e) => e.title.startsWith('Avis ')).map((e) => `n${e.title.slice(5)}`);
    expect(shownNotices).toHaveLength(4);
    expect(told.sort()).toEqual(shownNotices.sort());
  });

  it('old_recaps_purged_after_retention', async () => {
    const d = fresh();
    insertRecap(d, { id: 'old', createdAt: T0 - 31 * 24 * H, since: 0, until: T0 - 31 * 24 * H, entries: [], spoken: 's', sources: [] });
    insertRecap(d, { id: 'recent', createdAt: T0 - 5 * 24 * H, since: 0, until: T0 - 5 * 24 * H, entries: [], spoken: 's', sources: [] });
    await runRecap({ reason: 'manual', now: T0 }, runDeps(d, []));
    expect(getRecap(d, 'old')).toBeNull();
    expect(getRecap(d, 'recent')).not.toBeNull();
    setSetting(d, 'recap.retention_days', 3);
    await runRecap({ reason: 'manual', now: T0 + 1 }, runDeps(d, []));
    expect(getRecap(d, 'recent')).toBeNull();
  });
});

describe('DailyService recap', () => {
  function setup(o: { quiet?: () => QuietSignals; reader?: ScreenReader; online?: FakeModel | null; local?: FakeModel | null; locked?: () => boolean | null; now?: () => number } = {}) {
    const d = fresh();
    const events: DailyEvent[] = [];
    const spoken: string[] = [];
    const server = {
      notify: (method: string, params: unknown) => {
        if (method === 'daily.event') events.push(params as DailyEvent);
        if (method === 'voice.reply') spoken.push((params as { text: string }).text);
        return true;
      },
      request: vi.fn(async (method: string) => {
        if (method === 'system.quiet') return o.quiet?.() ?? CALM;
        if (method === 'system.presence') {
          const locked = o.locked ? o.locked() : false;
          if (locked === null) throw new Error('idle time unknown');
          return { idleMs: 0, locked };
        }
        if (method === 'grants.sync') return { revoked: 0 };
        throw new Error(`unexpected ${method}`);
      }),
    };
    const settings = settingsFromDb(d);
    const daily = new DailyService({ db: d, server: server as never, settings, now: o.now ?? (() => T0) });
    const tools: ToolDeps = { core: server as never, fetch: (() => Promise.reject(new Error('no network'))) as never, settings, now: () => new Date(T0), daily };
    if (o.reader || o.online !== undefined || o.local !== undefined) {
      daily.configureRecap({
        tools,
        pick: async ({ localOnly }) => (localOnly ? (o.local ? asModel(o.local) : null) : o.online ? asModel(o.online) : o.local ? asModel(o.local) : null),
        ...(o.reader ? { screenReader: () => o.reader! } : {}),
      });
    }
    const cards = () => events.flatMap((e) => (e.kind === 'alert' && e.alert.type === 'recap' ? [e.alert] : []));
    return { d, daily, events, spoken, cards, tools, settings };
  }

  const notice = (id: string, at: number) => ({
    id,
    source: 'gmail',
    at,
    importance: 'important' as const,
    title: `Avis ${id}`,
    body: null,
    sender: 'Awa',
    speechUnsafe: true,
    routed: 'held' as const,
    recapId: null,
  });

  it('recap_stored_and_notices_consumed', async () => {
    const { d, daily } = setup();
    insertNotice(d, notice('n1', T0 - H));
    const recap = await daily.runRecap('manual');
    expect(getRecap(d, recap.id)).toEqual(recap);
    expect(daily.recap()).toEqual(recap);
    expect(recap.entries.map((e) => e.title)).toEqual(['Avis n1']);
    expect(d.raw.prepare('SELECT recap_id FROM notices WHERE id = ?').get('n1')).toEqual({ recap_id: recap.id });
    // Consumed: not told again by the next recap.
    const next = await daily.runRecap('manual');
    expect(next.entries).toEqual([]);
  });

  it('busy_screen_read_retried_later_card_only', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      let calls = 0;
      const reader: ScreenReader = {
        read: async (app) => {
          calls++;
          if (calls === 1) throw new ReadUnavailable('busy');
          return [{ sourceId: app, externalId: 'm1', at: T0 - H, kind: 'email', from: 'Koffi', subject: 'Facture', text: 'Facture', trusted: false }];
        },
      };
      let now = T0;
      const { daily, d, spoken } = setup({ reader, now: () => now });
      setSetting(d, 'recap.sources', { whatsapp: false });
      const first = await daily.runRecap('manual');
      expect(first.sources.find((s) => s.id === 'gmail')).toMatchObject({ status: 'unavailable', reason: 'busy' });
      const said = spoken.length;
      now = T0 + RECAP_RETRY_MS;
      await vi.advanceTimersByTimeAsync(RECAP_RETRY_MS);
      const stored = (d.raw.prepare('SELECT json FROM recaps').all() as { json: string }[]).map((r) => JSON.parse(r.json) as Recap);
      const retry = stored.find((r) => r.id !== first.id)!;
      expect(stored).toHaveLength(2);
      // Only the busy source, over the same window; shown, never spoken.
      expect(retry.sources.map((s) => [s.id, s.status])).toEqual([['gmail', 'ok']]);
      expect(retry.since).toBe(first.since);
      // It keeps the first recap's end: the next recap starts there, and the day's recap is still the first.
      expect(retry.until).toBe(first.until);
      expect(daily.recap()!.id).toBe(first.id);
      expect(retry.entries.map((e) => e.title)).toEqual(['Facture']);
      expect(spoken).toHaveLength(said);
      // Tried once: a second busy read is not retried again.
      await vi.advanceTimersByTimeAsync(RECAP_RETRY_MS * 3);
      expect(calls).toBe(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it('deferred_recap_read_skipped_while_locked', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      let calls = 0;
      const reader: ScreenReader = {
        read: async () => {
          calls++;
          throw new ReadUnavailable('busy');
        },
      };
      // Locked, then lock state unknown: the retry never reads.
      for (const state of [true, null]) {
        calls = 0;
        const { daily, d } = setup({ reader, locked: () => (calls === 0 ? false : state) });
        setSetting(d, 'recap.sources', { whatsapp: false });
        await daily.runRecap('manual');
        expect(calls).toBe(1);
        await vi.advanceTimersByTimeAsync(RECAP_RETRY_MS * 2);
        expect(calls, String(state)).toBe(1);
        expect(d.raw.prepare('SELECT COUNT(*) AS n FROM recaps').get()).toEqual({ n: 1 });
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it('held_screen_sources_are_busy_and_not_read', async () => {
    let calls = 0;
    const reader: ScreenReader = { read: async () => (calls++, []) };
    const { daily } = setup({ reader });
    const recap = await daily.startRecap('session', { speak: false, screenHeld: true }).done;
    expect(calls).toBe(0);
    expect(recap.sources.filter((s) => s.id === 'gmail' || s.id === 'whatsapp').map((s) => s.reason)).toEqual(['busy', 'busy']);
  });

  it('concurrent_runs_share_one', async () => {
    const { daily } = setup();
    const a = daily.startRecap('manual');
    const b = daily.startRecap('session');
    expect(b.id).toBe(a.id);
    expect((await a.done).id).toBe((await b.done).id);
    const c = daily.startRecap('manual');
    expect(c.id).not.toBe(a.id);
    await c.done;
  });

  it('recap_spoken_when_voice_on_and_not_quiet', async () => {
    const { daily, spoken, cards, d } = setup();
    insertNotice(d, notice('n1', T0 - H));
    const recap = await daily.runRecap('session');
    expect(cards()).toEqual([
      {
        id: `recap:${recap.id}`,
        type: 'recap',
        title: RECAP_CARD_TITLE_FR,
        body: RECAP_CARD_BODY_FR(1),
        at: T0,
        late: false,
        reminderId: null,
        recapId: recap.id,
        actions: ['open_panel', 'dismiss'],
      },
    ]);
    expect(spoken).toEqual([recap.spoken]);

    // Voice replies off: the card only.
    const off = setup();
    setSetting(off.d, 'agent.reply_voice', false);
    insertNotice(off.d, notice('n2', T0 - H));
    await off.daily.runRecap('manual');
    expect(off.cards()).toHaveLength(1);
    expect(off.spoken).toEqual([]);
  });

  it('empty_recap_has_no_card_but_is_still_said', async () => {
    const { daily, spoken, cards } = setup();
    const recap = await daily.runRecap('session');
    expect(recap.entries).toEqual([]);
    expect(cards()).toEqual([]);
    expect(spoken).toEqual([recap.spoken]);
  });

  it('recap_card_waits_when_quiet', async () => {
    let quiet: QuietSignals = { ...CALM, cameraInUse: true };
    const { daily, spoken, cards, events, d } = setup({ quiet: () => quiet });
    insertNotice(d, notice('n1', T0 - H));
    const recap = await daily.runRecap('session');
    // Stored and announced to the panel, but no card and no voice during the call.
    expect(events).toContainEqual({ kind: 'recap_ready', recapId: recap.id });
    expect(cards()).toEqual([]);
    expect(spoken).toEqual([]);
    quiet = CALM;
    daily.power('wake', T0);
    await vi.waitFor(() => expect(cards()).toHaveLength(1));
    expect(spoken).toEqual([recap.spoken]);
    daily.close();
  });

  const reader: ScreenReader = {
    async read(app: ScreenApp): Promise<RecapItem[]> {
      if (app === 'gmail') return [item({ externalId: 'm1', subject: 'Votre facture', from: 'Comptable' })];
      if (app === 'whatsapp') {
        return [
          item({ sourceId: 'whatsapp', externalId: 'w1', kind: 'message', subject: 'Le client Bâtir attend', from: 'Koffi Mensah', text: 'Le client Bâtir attend' }),
          item({ sourceId: 'whatsapp', externalId: 'w2', kind: 'message', subject: 'Bonne soirée', from: 'Ama', text: 'Bonne soirée' }),
        ];
      }
      return [];
    },
  };

  it('recap_now_tool_returns_untrusted_entries', async () => {
    const { daily, tools, cards, spoken } = setup({ reader, online: keyword('cloud'), local: keyword('local') });
    const tool = recapNowTool(tools);
    expect(tool).toMatchObject({ name: 'recap_now', risk: 'read', sideEffects: false, output: 'untrusted', source: 'recap' });
    const out = await tool.run(tool.input.parse({}), { turnId: 't', callId: 'c', signal: new AbortController().signal, taint: { tainted: false, localOnly: false }, conversationId: 'conv' });
    expect(out.entries).toEqual([expect.objectContaining({ source: 'gmail', category: 'invoice', title: 'Votre facture', from: 'Comptable' })]);
    // Delivered like a session recap.
    expect(cards()).toHaveLength(1);
    expect(spoken).toEqual([daily.recap()!.spoken]);
  });

  it('recap_now_hides_local_only_text', async () => {
    const { tools } = setup({ reader, online: keyword('cloud'), local: keyword('local') });
    const tool = recapNowTool(tools);
    const out = await tool.run(tool.input.parse({}), { turnId: 't', callId: 'c', signal: new AbortController().signal, taint: { tainted: false, localOnly: false }, conversationId: 'conv' });
    expect(out.local).toEqual([{ source: 'whatsapp', count: 2, important: 1, note: '1 message WhatsApp important, détails dans le panneau' }]);
    const json = JSON.stringify(out);
    for (const w of ['Bâtir', 'Koffi', 'Mensah', 'Ama', 'soirée']) expect(json).not.toContain(w);
  });
});
