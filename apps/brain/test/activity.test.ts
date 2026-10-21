import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import { recordSpans, screenTime } from '../src/daily/activity.js';
import { applyPreset } from '../src/models/roles.js';
import { createRegistry, renderToolOutput, toolErrorOf, type ToolRegistry } from '../src/tools/registry.js';
import type { CoreClient, ToolCtx } from '../src/tools/types.js';
import { agentHarness, type Harness } from './fakes/agentHarness.js';
import { brainHarness, tick, until } from './fakes/brainRpc.js';
import { FakeDaily } from './fakes/fakeDaily.js';
import { FakeModel, callTools, say } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const { brain, ready } = brainHarness(tmp);
const TZ = 'Europe/Paris';
const MIN = 60_000;
const H = 60 * MIN;
/** Wednesday 21 October 2026, 15:00 in Paris (UTC+2). */
const NOW = Date.parse('2026-10-21T13:00:00Z');
/** Midnight in Paris that day. */
const TODAY = Date.parse('2026-10-20T22:00:00Z');

const opened: (Db | Harness)[] = [];
afterEach(() => {
  for (const o of opened.splice(0)) ('raw' in o ? o : o.db).close();
});

function db(): Db {
  const d = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  opened.push(d);
  return d;
}

const span = (bundleId: string, name: string, start: number, end: number) => ({ bundleId, name, start, end });
const rows = (d: Db) => d.raw.prepare('SELECT bundle_id, app_name, start_at, end_at FROM activity ORDER BY start_at').all();

const core = { request: async () => ({}) } as unknown as CoreClient;
const ctx: ToolCtx = { turnId: 't', callId: 'c', signal: new AbortController().signal };

function tools(daily: FakeDaily, settings: Record<string, unknown> = {}): ToolRegistry {
  return createRegistry({ core, fetch, settings: { get: (k) => settings[k] ?? null }, now: () => new Date(NOW), timeZone: TZ, daily });
}

async function run(reg: ToolRegistry, args: unknown): Promise<unknown> {
  const spec = reg.get('screen_time')!;
  try {
    return await spec.run(spec.input.parse(args), ctx);
  } catch (e) {
    return toolErrorOf(e);
  }
}

describe('activity store', () => {
  it('adjacent_spans_merged', () => {
    const d = db();
    recordSpans(d, [
      span('com.apple.Safari', 'Safari', TODAY, TODAY + 5 * MIN),
      // The core's 5-min cut: same app, no gap.
      span('com.apple.Safari', 'Safari', TODAY + 5 * MIN, TODAY + 10 * MIN),
      // 29 s later: still one span.
      span('com.apple.Safari', 'Safari', TODAY + 10 * MIN + 29_000, TODAY + 12 * MIN),
    ]);
    // Another batch: 30 s gap is a new span; another app in between too.
    recordSpans(d, [
      span('com.apple.Safari', 'Safari', TODAY + 12 * MIN + 30_000, TODAY + 13 * MIN),
      span('com.apple.Notes', 'Notes', TODAY + 13 * MIN, TODAY + 14 * MIN),
      span('com.apple.Safari', 'Safari\n‮evil', TODAY + 14 * MIN, TODAY + 15 * MIN),
    ]);
    expect(rows(d)).toEqual([
      { bundle_id: 'com.apple.Safari', app_name: 'Safari', start_at: TODAY, end_at: TODAY + 12 * MIN },
      { bundle_id: 'com.apple.Safari', app_name: 'Safari', start_at: TODAY + 12 * MIN + 30_000, end_at: TODAY + 13 * MIN },
      { bundle_id: 'com.apple.Notes', app_name: 'Notes', start_at: TODAY + 13 * MIN, end_at: TODAY + 14 * MIN },
      { bundle_id: 'com.apple.Safari', app_name: 'Safari evil', start_at: TODAY + 14 * MIN, end_at: TODAY + 15 * MIN },
    ]);
  });

  it('screen_time_clips_to_the_window', () => {
    const d = db();
    recordSpans(d, [
      span('com.apple.Safari', 'Safari', TODAY - H, TODAY + H),
      span('com.apple.Notes', 'Notes', TODAY + 2 * H, TODAY + 2 * H + 30 * MIN),
      span('com.apple.Mail', 'Mail', NOW + H, NOW + 2 * H),
    ]);
    expect(screenTime(d, { from: TODAY, to: NOW })).toEqual({
      totalMs: 90 * MIN,
      byApp: [
        { name: 'Safari', bundleId: 'com.apple.Safari', ms: H },
        { name: 'Notes', bundleId: 'com.apple.Notes', ms: 30 * MIN },
      ],
    });
    expect(screenTime(d, { from: TODAY, to: NOW, bundleId: 'com.apple.Notes' }).totalMs).toBe(30 * MIN);
  });

  it('activity_purged_after_retention', async () => {
    const b = brain();
    await ready(b);
    const now = Date.now();
    const DAY = 24 * H;
    await b.call('settings.set', { key: 'activity.retention_days', value: 10 });
    const notify = (spans: unknown[]) => b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'activity.spans', params: { spans } }) + '\n');
    notify([span('com.apple.Safari', 'Safari', now - 12 * DAY, now - 11 * DAY), span('com.apple.Notes', 'Notes', now - 9 * DAY, now - 9 * DAY + H)]);
    await until(() => (rows(b.ctx.db!) as unknown[]).length > 0, 'spans stored');
    expect(rows(b.ctx.db!)).toEqual([expect.objectContaining({ bundle_id: 'com.apple.Notes' })]);
    // Tracking off on the brain side too: spans are dropped.
    await b.call('settings.set', { key: 'activity.enabled', value: false });
    notify([span('com.apple.Mail', 'Mail', now - H, now)]);
    for (let i = 0; i < 20; i++) await tick();
    expect(rows(b.ctx.db!)).toHaveLength(1);
  });
});

describe('screen_time tool', () => {
  function seeded(): FakeDaily {
    const daily = new FakeDaily(() => NOW, TZ);
    daily.spans.push(
      span('com.apple.Safari', 'Safari', TODAY - 2 * H, TODAY - H),
      span('com.apple.Safari', 'Safari', TODAY + 9 * H, TODAY + 10 * H + 5 * MIN),
      span('com.apple.Notes', 'Notes', TODAY + 10 * H + 5 * MIN, TODAY + 10 * H + 50 * MIN),
      span('com.apple.Mail', 'Mail', TODAY + 11 * H, TODAY + 11 * H + 20 * MIN),
      span('com.a', 'A', TODAY + 12 * H, TODAY + 12 * H + 3 * MIN),
      span('com.b', 'B', TODAY + 12 * H + 3 * MIN, TODAY + 12 * H + 5 * MIN),
      span('com.c', 'C', TODAY + 12 * H + 5 * MIN, TODAY + 12 * H + 6 * MIN),
    );
    return daily;
  }

  it('screen_time_today_totals', async () => {
    const reg = tools(seeded());
    expect(await run(reg, { range: 'today' })).toEqual({
      from: '2026-10-21',
      to: '2026-10-21',
      total: '2 h 16 min',
      apps: [
        { app: 'Safari', time: '1 h 05 min' },
        { app: 'Notes', time: '45 min' },
        { app: 'Mail', time: '20 min' },
        { app: 'A', time: '3 min' },
        { app: 'B', time: '2 min' },
      ],
    });
    expect(await run(reg, { range: 'yesterday' })).toMatchObject({ from: '2026-10-20', total: '1 h 00 min' });
    expect(await run(reg, { range: 'week' })).toMatchObject({ from: '2026-10-15', to: '2026-10-21', total: '3 h 16 min' });
    expect(await run(reg, { range: '2026-10-21', app: 'safari' })).toEqual({
      from: '2026-10-21',
      to: '2026-10-21',
      app: 'Safari',
      total: '1 h 05 min',
    });
    expect(await run(reg, { range: 'today', app: 'Photoshop' })).toMatchObject({ app: 'Photoshop', total: '0 min' });
    expect(await run(reg, { range: '2026-02-30' })).toMatchObject({ error: 'invalid_day' });
    expect(await run(tools(seeded(), { 'activity.enabled': false }), { range: 'today' })).toMatchObject({ error: 'disabled' });
    // App names are other vendors' strings: wrapped as untrusted, source activity.
    const spec = reg.get('screen_time')!;
    expect(spec).toMatchObject({ risk: 'read', sideEffects: false, output: 'untrusted', source: 'activity' });
    expect(renderToolOutput(spec, { apps: [] })).toContain('activity');
  });

  it('screen_time_routes_local_by_default', async () => {
    const ECO = applyPreset('economique');
    const GENERAL = `deepseek/${ECO.general!.model}`;
    const make = (local: FakeModel | null, cloud: FakeModel) => {
      const h = agentHarness({
        dir: tmp(),
        keys: { deepseek: 'cle-test', dashscope: 'cle-test' },
        cloud: { [GENERAL]: cloud },
        local,
        classify: 'general',
        daily: seeded(),
        now: () => new Date(NOW),
        settings: { 'models.roles': ECO },
      });
      opened.push(h);
      return h;
    };
    // An online general role is configured, yet the screen-time answer is written by the local model.
    const cloud = new FakeModel([callTools({ name: 'screen_time', args: { range: 'today' } })]);
    const local = new FakeModel([say('Environ trois heures.')], { kind: 'local' });
    const h = make(local, cloud);
    expect(await h.run('combien de temps j’ai passé sur mon Mac aujourd’hui ?')).toMatchObject({ status: 'done', text: 'Environ trois heures.' });
    expect(cloud.calls).toBe(1);
    expect(JSON.stringify(local.requests[0]!.messages)).toContain('Safari');
    expect(h.events.filter((e) => e.kind === 'route').map((e) => (e as { role: string }).role)).toEqual(['general', 'local_simple']);

    // No local model: the data never goes online.
    const cloud2 = new FakeModel([callTools({ name: 'screen_time', args: { range: 'today' } }), say('jamais')]);
    const h2 = make(null, cloud2);
    const res = await h2.run('combien de temps sur Safari ?');
    expect(res.status).toBe('error');
    expect(cloud2.calls).toBe(1);
    expect(h2.events.at(-1)).toMatchObject({ kind: 'error', code: 'no_model' });
    expect(cloud2.requests.flatMap((r) => r.messages).filter((m) => m.role === 'tool')).toEqual([]);
  });
});
