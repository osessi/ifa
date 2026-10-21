import { join } from 'node:path';
import type { MemoryChanged, MemoryPressure } from '@ifa/protocol';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { openDatabase } from '../src/db/open.js';
import type { CapturedTurn } from '../src/memory/capture.js';
import type { Embedder } from '../src/memory/embedding/embedder.js';
import type { ExtractionOutput } from '../src/memory/extract.js';
import { forgetLater } from '../src/memory/forget.js';
import { MemoryStore } from '../src/memory/store.js';
import { VectorIndex } from '../src/memory/vectors.js';
import { MemoryWorker, type WorkerDeps } from '../src/memory/worker.js';
import { getSetting, setSetting } from '../src/settings/store.js';
import { settingsFromDb } from '../src/tools/registry.js';
import { callTools, FakeModel, say, type FakeStep } from './fakes/fakeModel.js';
import { HashEmbedder } from './fakes/hashEmbedder.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
/** Wednesday 21 October 2026, noon UTC. */
const NOW = Date.UTC(2026, 9, 21, 12);
const DAY = 86_400_000;
const GB = 1024 ** 3;

const AWA: ExtractionOutput = {
  title: 'Awa chez Sonatel',
  importance: 0.6,
  entities: [
    { ref: 'e1', name: 'Awa', kind: 'person' },
    { ref: 'e2', name: 'Sonatel', kind: 'organization' },
  ],
  facts: [
    {
      subject: 'e1',
      predicate: 'works_at',
      object: 'e2',
      statement: 'Awa travaille chez Sonatel.',
      level: 'semantic',
      exclusive: true,
      confidence: 0.9,
      importance: 0.6,
    },
  ],
};
const save = () => callTools({ name: 'save_memory', args: AWA });

class CountingEmbedder extends HashEmbedder {
  calls = 0;
  override async embed(texts: string[], purpose: 'query' | 'document', signal?: AbortSignal) {
    this.calls++;
    return super.embed(texts, purpose, signal);
  }
}

const turn = (over: Partial<CapturedTurn> = {}): CapturedTurn => ({
  turnId: 't1',
  conversationId: 'c1',
  trigger: 'text',
  userText: 'Awa a commencé chez Sonatel',
  reply: 'Noté, Awa travaille chez Sonatel.',
  tools: [],
  flags: { tainted: false, localOnly: false },
  startedAt: NOW,
  endedAt: NOW + 1000,
  messageRange: null,
  ...over,
});

/** Real macrotasks (setImmediate is not faked) so the pass's awaits and yields run. */
const drain = async () => {
  for (let i = 0; i < 200; i++) await new Promise((r) => setImmediate(r));
};

function setup(o: Partial<Pick<WorkerDeps, 'power' | 'freeDisk'>> & { online?: FakeModel | null; offline?: FakeModel | null; embedder?: Embedder | null } = {}) {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  let t = NOW;
  const now = () => t;
  const store = new MemoryStore(db, now);
  const index = new VectorIndex(db);
  const emitted: MemoryChanged[] = [];
  const pressure: MemoryPressure[] = [];
  const embedder = o.embedder === undefined ? new CountingEmbedder() : o.embedder;
  const worker = new MemoryWorker({
    db,
    store,
    index,
    embedder,
    env: { mode: 'auto', offline: () => o.offline ?? null, online: async () => o.online ?? null },
    settings: settingsFromDb(db),
    power: o.power ?? (async () => ({ onBattery: false, profile: 'reactive' })),
    now,
    timeZone: 'UTC',
    emitChanged: (c) => emitted.push(c),
    notifyPressure: (p) => pressure.push(p),
    freeDisk: o.freeDisk ?? (async () => 100 * GB),
  });
  const tick = async (ms: number) => {
    t += ms;
    await vi.advanceTimersByTimeAsync(ms);
    await drain();
  };
  const episode = (content: string, over: { ts?: number; extraction?: 'pending' | 'skipped'; importance?: number } = {}) =>
    store.createEpisode({
      ts: over.ts ?? t,
      endedAt: (over.ts ?? t) + 1000,
      source: 'conversation',
      title: content.slice(0, 40),
      content,
      importance: over.importance ?? 0.4,
      localOnly: false,
      tainted: false,
      extraction: over.extraction ?? 'pending',
    });
  return { db, store, index, worker, emitted, pressure, embedder, tick, episode, now, setNow: (v: number) => (t = v) };
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
});
afterEach(() => {
  vi.useRealTimers();
});

describe('memory worker', () => {
  it('episode_flows_to_facts_and_vectors', async () => {
    const env = setup({ online: new FakeModel([save()], { modelId: 'cloud-x' }) });
    env.worker.turnEnded(turn());
    // Captured off the response path.
    expect(env.db.raw.prepare('SELECT count(*) AS n FROM episodes').get()).toEqual({ n: 0 });
    await drain();
    expect(env.db.raw.prepare('SELECT count(*) AS n FROM episodes').get()).toEqual({ n: 1 });

    await env.tick(19_000);
    expect(env.db.raw.prepare("SELECT extraction FROM episodes").get()).toEqual({ extraction: 'pending' });
    await env.tick(1_000);
    expect(env.db.raw.prepare('SELECT extraction FROM episodes').get()).toEqual({ extraction: 'done' });
    expect(env.db.raw.prepare('SELECT count(*) AS n FROM facts').get()).toEqual({ n: 1 });
    expect(env.db.raw.prepare("SELECT count(*) AS n FROM memory_docs WHERE embed_state != 'done'").get()).toEqual({ n: 0 });
    expect(env.emitted).toHaveLength(1);
    const ep = env.db.raw.prepare('SELECT id FROM episodes').get() as { id: string };
    expect(env.emitted[0]).toMatchObject({ full: false });
    expect(env.emitted[0]!.upserted).toContain(`episode:${ep.id}`);
    expect(env.emitted[0]!.kinds).toEqual(expect.arrayContaining(['episode', 'fact', 'entity']));
  });

  it('turn_aborts_running_job', async () => {
    let aborted = 0;
    const blocking: FakeStep = (req) =>
      new Promise((_, reject) =>
        req.signal.addEventListener('abort', () => {
          aborted++;
          reject(new Error('aborted'));
        }),
      );
    const local = new FakeModel([blocking, save()], { kind: 'local', modelId: 'local-y' });
    const env = setup({ offline: local });
    env.episode('Awa a commencé chez Sonatel');
    env.worker.kick('episode');
    await env.tick(20_000);
    expect(local.calls).toBe(1);

    env.worker.turnStarted('t2');
    expect(aborted).toBe(1);
    await env.tick(60_000);
    expect(local.calls).toBe(1);

    env.worker.turnEnded(null);
    await env.tick(4_000);
    expect(local.calls).toBe(1);
    await env.tick(1_000);
    expect(local.calls).toBe(2);
    expect(env.db.raw.prepare('SELECT extraction, extraction_attempts AS n FROM episodes').get()).toEqual({ extraction: 'done', n: 0 });
  });

  it('idle_has_only_scheduled_timers', async () => {
    const env = setup({ online: new FakeModel([save()]) });
    env.worker.turnEnded(turn());
    await drain();
    await env.tick(20_000);
    await env.tick(5_000);
    expect(env.worker.armedTimers()).toEqual(['summary']);
    expect(vi.getTimerCount()).toBe(1);

    const id = env.episode('À oublier', { extraction: 'skipped' });
    forgetLater({ db: env.db, index: env.index, now: env.now }, [{ kind: 'episode', id }], 'agent');
    env.worker.kick('forget');
    await env.tick(20_000);
    expect(env.worker.armedTimers().sort()).toEqual(['purge', 'summary']);
    expect(vi.getTimerCount()).toBe(2);
  });

  it('battery_defers_local_work', async () => {
    const online = new FakeModel([save()]);
    const env = setup({ online, power: async () => ({ onBattery: true, profile: 'auto' }) });
    env.episode('Awa a commencé chez Sonatel');
    env.worker.kick('episode');
    await env.tick(20_000);
    expect(env.db.raw.prepare('SELECT extraction FROM episodes').get()).toEqual({ extraction: 'done' });
    expect((env.embedder as CountingEmbedder).calls).toBe(0);
    expect(env.worker.armedTimers().filter((t) => t === 'battery')).toEqual(['battery']);
  });

  it('summary_timer_generates_and_rearms', async () => {
    const online = new FakeModel([], { otherwise: say('Une journée avec Awa.') });
    const env = setup({ online });
    env.episode('Dîner avec Awa', { extraction: 'skipped' });
    env.worker.start();
    await env.tick(60_000);
    expect(env.db.raw.prepare('SELECT count(*) AS n FROM summaries').get()).toEqual({ n: 0 });
    // 21:30 UTC.
    await env.tick(Date.UTC(2026, 9, 21, 21, 30) - env.now());
    expect(env.db.raw.prepare("SELECT period_start AS d FROM summaries WHERE period = 'day'").all()).toEqual([{ d: '2026-10-21' }]);
    expect(env.worker.armedTimers()).toContain('summary');
    env.episode('Thé avec Awa', { ts: Date.UTC(2026, 9, 22, 12), extraction: 'skipped' });
    await env.tick(DAY);
    expect(env.db.raw.prepare("SELECT period_start AS d FROM summaries WHERE period = 'day' ORDER BY d").all()).toEqual([
      { d: '2026-10-21' },
      { d: '2026-10-22' },
    ]);
  });

  it('grace_purge_timer', async () => {
    const env = setup();
    const id = env.episode('À oublier', { extraction: 'skipped' });
    forgetLater({ db: env.db, index: env.index, now: env.now }, [{ kind: 'episode', id }], 'agent');
    env.worker.kick('forget');
    await env.tick(20_000);
    expect(env.store.getEpisode(id)).not.toBeNull();
    await env.tick(10 * 60_000 - 20_000);
    expect(env.store.getEpisode(id)).toBeNull();
    expect(env.emitted.at(-1)).toMatchObject({ full: true });
  });

  it('failure_isolated', async () => {
    const online = new FakeModel([new Error('boom'), save()]);
    const env = setup({ online });
    const a = env.episode('Premier', { ts: NOW - 2000 });
    const b = env.episode('Awa a commencé chez Sonatel', { ts: NOW - 1000 });
    env.worker.kick('episode');
    await env.tick(20_000);
    expect(env.store.getEpisode(a)!.extraction).toBe('pending');
    expect(env.store.getEpisode(b)!.extraction).toBe('done');
    // The failed one is retried later, on its own timer.
    expect(env.worker.armedTimers()).toContain('kick');
  });

  it('storage_snapshot_daily', async () => {
    const env = setup();
    const history = () => getSetting(env.db, 'memory.storage_history') as { day: string; bytes: number }[];
    env.worker.kick('start');
    await env.tick(20_000);
    env.worker.kick('start');
    await env.tick(20_000);
    expect(history()).toHaveLength(1);
    expect(history()[0]!.day).toBe('2026-10-21');
    expect(history()[0]!.bytes).toBeGreaterThan(0);
    for (let i = 0; i < 95; i++) {
      env.setNow(env.now() + DAY);
      env.worker.kick('start');
      await env.tick(20_000);
    }
    expect(history()).toHaveLength(90);
    expect(env.db.raw.prepare("SELECT count(*) AS n FROM audit_log WHERE action = 'memory.compact'").get()).toEqual({ n: 0 });
  });

  it('old_activity_pruned_without_compaction', async () => {
    const env = setup();
    env.db.raw
      .prepare("INSERT INTO activity (app, bundle_id, title, started_at, ended_at) VALUES ('Notes', 'com.apple.Notes', NULL, ?, ?)")
      .run(NOW - 200 * DAY, NOW - 200 * DAY + 60_000);
    env.worker.kick('start');
    await env.tick(20_000);
    expect(env.db.raw.prepare('SELECT count(*) AS n FROM activity').get()).toEqual({ n: 0 });
  });

  it('summary_period_that_keeps_failing_is_tried_three_times', async () => {
    const online = new FakeModel([], { otherwise: say('') });
    const env = setup({ online });
    env.episode('Hier', { ts: NOW - DAY, extraction: 'skipped' });
    for (let i = 0; i < 5; i++) {
      env.worker.kick('settings');
      await env.tick(20_000);
    }
    expect(online.calls).toBe(3);
  });

  describe('storage pressure', () => {
    const long = 'Réunion de projet avec Awa sur le budget. '.repeat(25).trim();
    const shorter = 'Réunion avec Awa sur le budget du projet. '.repeat(11).trim();

    it('tells_the_owner_first_then_condenses_then_stops_on_relief', async () => {
      let free = 2 * GB;
      const online = new FakeModel([], { otherwise: say(shorter) });
      const env = setup({ online, freeDisk: async () => free });
      const id = env.episode(long, { ts: NOW - 30 * DAY, extraction: 'skipped' });
      env.worker.kick('start');
      await env.tick(20_000);
      expect(env.pressure).toEqual([
        { state: 'critical', reason: 'disk', freeDiskBytes: 2 * GB, dbBytes: expect.any(Number), minFreeBytes: 5 * GB, maxDbBytes: null },
      ]);
      // Told first: nothing condensed yet.
      expect(online.calls).toBe(0);
      expect(env.store.getEpisode(id)!.content).toBe(long);

      env.setNow(env.now() + DAY);
      env.worker.kick('start');
      await env.tick(20_000);
      // Reminded each day it lasts, then condensing.
      expect(env.pressure.map((p) => p.state)).toEqual(['critical', 'critical', 'condensing']);
      expect(env.store.getEpisode(id)!.content).toBe(shorter);

      free = 50 * GB;
      env.worker.kick('start');
      await env.tick(20_000);
      expect(env.pressure.map((p) => p.state)).toEqual(['critical', 'critical', 'condensing', 'relieved']);
    });

    it('never_condenses_when_turned_off_or_pinned', async () => {
      const online = new FakeModel([], { otherwise: say(shorter) });
      const env = setup({ online, freeDisk: async () => GB / 2 });
      const pinned = env.episode(long, { extraction: 'skipped' });
      env.db.raw.prepare('UPDATE episodes SET pinned = 1 WHERE id = ?').run(pinned);
      const important = env.episode(long, { extraction: 'skipped', importance: 0.9 });
      const waiting = env.episode(long, { extraction: 'pending' });
      env.db.raw.prepare("UPDATE episodes SET extraction = 'failed' WHERE id = ?").run(waiting);
      for (let i = 0; i < 2; i++) {
        env.worker.kick('start');
        await env.tick(20_000);
      }
      for (const id of [pinned, important, waiting]) expect(env.store.getEpisode(id)!.content).toBe(long);

      setSetting(env.db, 'memory.pressure.condense', false);
      const plain = env.episode(long, { extraction: 'skipped' });
      env.worker.kick('settings');
      await env.tick(20_000);
      expect(env.store.getEpisode(plain)!.content).toBe(long);
      expect(online.calls).toBe(0);
    });

    it('stops_retrying_an_episode_after_three_refusals', async () => {
      // Far below the floor: refused every time.
      const online = new FakeModel([], { otherwise: say('Court.') });
      const env = setup({ online, freeDisk: async () => GB / 2 });
      env.episode(long, { extraction: 'skipped' });
      for (let i = 0; i < 6; i++) {
        env.worker.kick('start');
        await env.tick(20_000);
      }
      expect(online.calls).toBe(3);
    });

  });
});
