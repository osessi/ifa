import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { log } from '../src/log.js';
import { openDatabase, type Db } from '../src/db/open.js';
import { verifyAudit } from '../src/audit/log.js';
import { auditNoticeSink, bannerToNotice, bannerWatchRules, isBannerSettingKey, syncBannerWatch, triagedNoticeSink } from '../src/tasks/banners.js';
import type { DailyEvent } from '@ifa/protocol';
import { DailyService } from '../src/daily/service.js';
import type { CompleteResult } from '../src/models/types.js';
import { setSetting } from '../src/settings/store.js';
import { settingsFromDb } from '../src/tools/registry.js';
import { FakeModel } from './fakes/fakeModel.js';
import type { PolicyOf, ScreenPolicy } from '../src/tasks/policy.js';
import { brainHarness } from './fakes/brainRpc.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const { brain, ready } = brainHarness(tmp);
const dbs: Db[] = [];
afterEach(() => {
  for (const db of dbs.splice(0)) db.close();
});
const openDb = () => {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  dbs.push(db);
  return db;
};

const banner = { source: 'whatsapp', at: 1_760_000_000_000, title: 'Awa', subtitle: null, body: 'J’arrive à 15 h, garde le secret 1234' };
const policies =
  (p: Record<string, ScreenPolicy>): PolicyOf =>
  (s) =>
    p[s] ?? 'online';
const settings = (values: Record<string, unknown>) => ({ get: (k: string) => values[k] ?? null });

describe('banners', () => {
  it('banner_to_notice_shape', () => {
    const n = bannerToNotice(banner);
    expect(n.id).toMatch(/^[A-Za-z0-9_-]{1,48}$/);
    expect(n.id).toHaveLength(32);
    expect(n).toEqual({
      id: n.id,
      source: 'whatsapp',
      at: banner.at,
      title: 'Nouveau message WhatsApp',
      body: banner.body,
      sender: 'Awa',
      speechUnsafe: true,
    });
    // Same banner, same id; another body, another id.
    expect(bannerToNotice({ ...banner }).id).toBe(n.id);
    expect(bannerToNotice({ ...banner, body: 'autre' }).id).not.toBe(n.id);
    expect(bannerToNotice({ ...banner, source: 'gmail', title: null, body: null })).toMatchObject({
      title: 'Nouveau message Gmail',
      sender: null,
      body: null,
    });
  });

  it('watch_list_respects_policy_and_switch', () => {
    // Default: both on; local first (strictest first).
    expect(bannerWatchRules(policies({ whatsapp: 'local' }), settings({}))).toEqual([
      { source: 'whatsapp', names: ['WhatsApp'], hosts: ['web.whatsapp.com'] },
      { source: 'gmail', names: ['Gmail'], hosts: ['mail.google.com'] },
    ]);
    // WhatsApp refused: never watched.
    expect(bannerWatchRules(policies({ whatsapp: 'refuse' }), settings({})).map((r) => r.source)).toEqual(['gmail']);
    // Switched off by the owner.
    expect(bannerWatchRules(policies({}), settings({ 'tasks.banners': { gmail: false } })).map((r) => r.source)).toEqual([
      'whatsapp',
    ]);
    expect(bannerWatchRules(policies({}), settings({ 'tasks.banners': { gmail: false, whatsapp: false } }))).toEqual([]);
    // A malformed switch keeps the default (on).
    expect(bannerWatchRules(policies({}), settings({ 'tasks.banners': 'off' }))).toHaveLength(2);
    expect(isBannerSettingKey('tasks.banners')).toBe(true);
    expect(isBannerSettingKey('privacy.sources')).toBe(true);
    expect(isBannerSettingKey('privacy.local_only_sources')).toBe(true);
    expect(isBannerSettingKey('models.roles')).toBe(false);
  });

  it('sync_sends_the_watch_list_and_survives_core_errors', async () => {
    const calls: unknown[] = [];
    await syncBannerWatch({ request: async (_m: 'banners.watch', p: unknown) => (calls.push(p), { ok: true, active: true }) }, []);
    expect(calls).toEqual([{ rules: [] }]);
    const warn = vi.spyOn(log, 'warn').mockImplementation(() => {});
    await expect(
      syncBannerWatch(
        {
          request: async () => {
            throw new Error('no core');
          },
        },
        [],
      ),
    ).resolves.toBeUndefined();
    expect(warn).toHaveBeenCalledTimes(1);
    warn.mockRestore();
  });

  it('banner_text_never_in_audit', () => {
    const db = openDb();
    auditNoticeSink(db)(bannerToNotice(banner));
    const rows = db.raw.prepare("SELECT action, payload_json FROM audit_log").all() as { action: string; payload_json: string }[];
    expect(rows).toEqual([{ action: 'tasks.banner', payload_json: JSON.stringify({ source: 'whatsapp' }) }]);
    const all = rows.map((r) => r.payload_json).join(' ');
    for (const text of ['Awa', 'secret', '15 h']) expect(all).not.toContain(text);
    expect(verifyAudit(db)).toEqual({ ok: true, brokenAt: null });
  });

  it('brain_sends_watch_list_and_routes_banners_without_text_in_the_audit', async () => {
    const b = brain();
    await ready(b);
    const until = async (ok: () => boolean) => {
      for (let i = 0; i < 100 && !ok(); i++) await new Promise((r) => setTimeout(r, 10));
      expect(ok()).toBe(true);
    };
    const watches = () => b.coreCalls.filter((c) => c.method === 'banners.watch');
    await until(() => watches().length === 1);
    expect(watches()[0]!.params.rules).toHaveLength(2);
    await b.call('settings.set', { key: 'tasks.banners', value: { gmail: false, whatsapp: false } });
    await until(() => watches().length === 2);
    expect(watches()[1]!.params).toEqual({ rules: [] });
    b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'notice.banner', params: banner }) + '\n');
    const rows = () =>
      b.ctx.db!.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'notice.routed'").all() as { payload_json: string }[];
    await until(() => rows().length === 1);
    // No triage model here: unclassified, so held for the recap.
    expect(JSON.parse(rows()[0]!.payload_json)).toMatchObject({ source: 'whatsapp', importance: 'normal', route: 'held' });
    const all = (b.ctx.db!.raw.prepare('SELECT payload_json FROM audit_log').all() as { payload_json: string }[]).map((r) => r.payload_json);
    expect(all.some((p) => p.includes('Awa') || p.includes('secret'))).toBe(false);
  });
});

describe('live notices', () => {
  const CALM = { cameraInUse: false, fullscreen: false, recordingApp: null, micInUseByOther: false };
  const answer = (category: string) => (): CompleteResult => ({ text: JSON.stringify({ items: [{ id: '1', category }] }), toolCalls: [], usage: { inputTokens: 1, outputTokens: 1 }, finish: 'stop' });
  function setup(category = 'client') {
    const db = openDb();
    const events: DailyEvent[] = [];
    const spoken: string[] = [];
    const server = {
      notify: (method: string, params: unknown) => {
        if (method === 'daily.event') events.push(params as DailyEvent);
        if (method === 'voice.reply') spoken.push((params as { text: string }).text);
        return true;
      },
      request: vi.fn(async (method: string) => {
        if (method === 'system.quiet') return CALM;
        throw new Error(`unexpected ${method}`);
      }),
    };
    const settings = settingsFromDb(db);
    const daily = new DailyService({ db, server: server as never, settings, now: () => banner.at + 1000 });
    const local = new FakeModel([], { kind: 'local', otherwise: answer(category) });
    const online = new FakeModel([], { kind: 'cloud', otherwise: answer(category) });
    const sink = triagedNoticeSink({
      db,
      settings,
      submit: (n) => daily.submitNotice(n),
      pick: async ({ localOnly }) => (localOnly ? { client: local, role: 'local_simple', info: null } : { client: online, role: 'general', info: { provider: 'deepseek' } as never }),
    });
    const cards = () => events.flatMap((e) => (e.kind === 'alert' && e.alert.type === 'notice' ? [e.alert] : []));
    return { db, daily, sink, cards, spoken, local, online };
  }

  it('banner_notice_reaches_deliverer', async () => {
    const s = setup();
    await s.sink(bannerToNotice(banner));
    // WhatsApp: classified by the local model only, shown as a card, never spoken.
    expect(s.local.requests).toHaveLength(1);
    expect(s.online.requests).toHaveLength(0);
    expect(s.cards()).toHaveLength(1);
    expect(s.cards()[0]).toMatchObject({ title: 'Nouveau message WhatsApp', actions: ['mute', 'dismiss'] });
    expect(s.spoken).toEqual([]);
    // Spoken channel chosen for WhatsApp: a template at most, never the sender nor the text.
    setSetting(s.db, 'notify.sources', { whatsapp: 'voice' });
    setSetting(s.db, 'agent.reply_voice', true);
    await s.sink(bannerToNotice({ ...banner, body: 'Autre message' }));
    for (const t of s.spoken) expect(t).not.toMatch(/Awa|Autre/);
  });

  it('normal_banner_held_for_the_recap', async () => {
    const s = setup('chit_chat');
    await s.sink(bannerToNotice({ ...banner, source: 'gmail' }));
    expect(s.online.requests).toHaveLength(1);
    expect(s.cards()).toEqual([]);
    expect(s.db.raw.prepare('SELECT routed, importance FROM notices').all()).toEqual([{ routed: 'held', importance: 'normal' }]);
  });

  it('muted_sender_notice_dropped', async () => {
    const s = setup();
    const n = bannerToNotice(banner);
    await s.sink(n);
    expect(s.daily.muteNotice(n.id)).toBe(true);
    // Unknown notice, or one without a sender: nothing muted.
    expect(s.daily.muteNotice('absent')).toBe(false);
    await s.sink(bannerToNotice({ ...banner, body: 'Encore' }));
    expect(s.cards()).toHaveLength(1);
    expect(s.local.requests).toHaveLength(1);
    // Another sender still comes through.
    await s.sink(bannerToNotice({ ...banner, title: 'Koffi', body: 'Salut' }));
    expect(s.cards()).toHaveLength(2);
  });
});
