import type { GraphEdge, GraphNode } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import type { Db } from '../src/db/open.js';
import { forgetLater } from '../src/memory/forget.js';
import { GraphSnapshots } from '../src/memory/graph.js';
import { MemoryStore } from '../src/memory/store.js';
import { brainHarness, type Brain } from './fakes/brainRpc.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();
const { brain, ready } = brainHarness(tmp);
const DAY = 86_400_000;
const T0 = Date.UTC(2026, 9, 1, 12);
const CLEAN = { localOnly: false, tainted: false };

type Page = { nodes: GraphNode[]; edges: GraphEdge[]; next: string | null; truncated?: boolean };

async function started() {
  const clock = { now: T0 };
  const b = brain({ now: () => new Date(clock.now) });
  await ready(b);
  const db = b.ctx.db!;
  return { b, db, clock, store: new MemoryStore(db, () => clock.now) };
}

const entity = (store: MemoryStore, name: string, at = T0) => store.insertEntity({ name, kind: 'person', aliases: [], seenAt: at, ...CLEAN });
const episode = (store: MemoryStore, title: string, ts = T0) =>
  store.createEpisode({ ts, endedAt: ts + 1000, source: 'conversation', title, content: title, importance: 0.5, ...CLEAN, extraction: 'skipped' });
const coMention = (db: Db, a: string, b: string) =>
  db.raw
    .prepare("INSERT INTO edges (a_id, b_id, kind, weight, first_at, last_at) VALUES (?, ?, 'co_mention', 1, ?, ?)")
    .run(a < b ? a : b, a < b ? b : a, T0, T0);

async function graph(b: Brain, params: Record<string, unknown>): Promise<Page> {
  const res = await b.call('memory.graph', params);
  if (res.error) throw new Error(res.error.message);
  return res.result as Page;
}

async function loadAll(b: Brain, params: Record<string, unknown>): Promise<Page[]> {
  const pages = [await graph(b, params)];
  while (pages.at(-1)!.next) {
    pages.push(await graph(b, { limit: params.limit, cursor: pages.at(-1)!.next }));
  }
  return pages;
}

const ids = (xs: { id: string }[]) => xs.map((x) => x.id);
const error = async (b: Brain, params: Record<string, unknown>) => (await b.call('memory.graph', params)).error?.message;
const frame = (p: Page) => Buffer.byteLength(JSON.stringify(p));

describe('memory graph snapshots', () => {
  it('pages_keep_cross_page_edges', async () => {
    const { b, db, store } = await started();
    db.raw.transaction(() => {
      const chain = Array.from({ length: 3000 }, (_, i) => entity(store, `Personne ${i}`));
      for (let i = 1; i < chain.length; i++) coMention(db, chain[i - 1]!, chain[i]!);
    })();
    const pages = await loadAll(b, { limit: 1000 });
    expect(pages).toHaveLength(3);
    const nodes = pages.flatMap((p) => ids(p.nodes));
    const edges = pages.flatMap((p) => ids(p.edges));
    expect(new Set(nodes).size).toBe(nodes.length);
    expect(nodes).toHaveLength(3000);
    expect(new Set(edges).size).toBe(edges.length);
    expect(edges).toHaveLength(2999);
    // Every edge of page k ends at nodes of pages <= k, with at least one end in page k.
    const seen = new Set<string>();
    for (const p of pages) {
      const own = new Set(ids(p.nodes));
      for (const n of own) seen.add(n);
      for (const e of p.edges) {
        expect(seen.has(e.source) && seen.has(e.target)).toBe(true);
        expect(own.has(e.source) || own.has(e.target)).toBe(true);
      }
    }
  }, 60_000);

  it('snapshot_ignores_decay_between_pages', async () => {
    const { db, store, clock } = await started();
    db.raw.transaction(() => {
      for (let i = 0; i < 300; i++) {
        const at = T0 - (i % 50) * DAY;
        if (i % 2) entity(store, `Personne ${i}`, at);
        else episode(store, `Moment ${i}`, at);
      }
    })();
    // A TTL longer than the jump: only decay moves, the snapshot stays alive.
    const snaps = new GraphSnapshots({ now: () => clock.now, ttlMs: 365 * DAY });
    const pages = [snaps.page(db, { limit: 50 })];
    while (pages.at(-1)!.next) {
      clock.now += 30 * DAY;
      pages.push(snaps.page(db, { limit: 50, cursor: pages.at(-1)!.next! }));
    }
    const nodes = pages.flatMap((p) => ids(p.nodes));
    expect(nodes).toHaveLength(300);
    expect(new Set(nodes).size).toBe(300);
  });

  it('empty_memory_has_one_empty_page', async () => {
    const { b } = await started();
    expect(await graph(b, {})).toEqual({ nodes: [], edges: [], next: null });
  });

  it('kinds_filter', async () => {
    const { b, db, store } = await started();
    entity(store, 'Awa');
    episode(store, 'Awa à Cotonou');
    db.raw
      .prepare(
        `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, created_at)
         VALUES ('s1', 'day', '2026-10-01', ?, 'Awa était à Cotonou.', '{}', ?)`,
      )
      .run(T0 + DAY, T0 + DAY);
    store.indexDoc('summary', 's1', 'Awa était à Cotonou.', T0 + DAY, CLEAN);
    const res = await graph(b, { kinds: ['summary'] });
    expect(ids(res.nodes)).toEqual(['summary:s1']);
    const two = await graph(b, { kinds: ['entity', 'episode'] });
    expect(new Set(two.nodes.map((n) => n.kind))).toEqual(new Set(['entity', 'episode']));
  });

  it('forget_invalidates_snapshots', async () => {
    const { b, db, store, clock } = await started();
    const made = Array.from({ length: 20 }, (_, i) => entity(store, `Personne ${i}`));
    const first = await graph(b, { limit: 10 });
    const later = made.find((id) => !ids(first.nodes).includes(`entity:${id}`))!;
    expect((await b.call('memory.forget', { targets: [{ kind: 'entity', id: later }] })).error).toBeUndefined();
    expect(await error(b, { limit: 10, cursor: first.next })).toBe('snapshot_expired');
    const fresh = (await loadAll(b, { limit: 10 })).flatMap((p) => ids(p.nodes));
    expect(fresh).not.toContain(`entity:${later}`);
    expect(fresh).toHaveLength(19);

    // The agent's forget (a grace period) does the same.
    const again = await graph(b, { limit: 10 });
    const victim = fresh.find((id) => !ids(again.nodes).includes(id))!.slice('entity:'.length);
    forgetLater({ db, index: null, now: () => clock.now }, [{ kind: 'entity', id: victim }], 'agent');
    b.ctx.agent!.memory.kick('forget');
    expect(await error(b, { limit: 10, cursor: again.next })).toBe('snapshot_expired');
  });

  it('policy_change_invalidates_snapshots', async () => {
    const { b, store } = await started();
    for (let i = 0; i < 20; i++) entity(store, `Personne ${i}`);
    const first = await graph(b, { limit: 10 });
    b.ctx.agent!.memory.policyChanged();
    expect(await error(b, { limit: 10, cursor: first.next })).toBe('snapshot_expired');
  });

  it('upsert_keeps_snapshot', async () => {
    const { b, store } = await started();
    for (let i = 0; i < 20; i++) entity(store, `Personne ${i}`);
    const ep = episode(store, 'Awa à Cotonou');
    const first = await graph(b, { limit: 10 });
    expect((await b.call('memory.update', { kind: 'episode', id: ep, patch: { title: 'Awa à Porto-Novo' } })).error).toBeUndefined();
    const second = await graph(b, { limit: 10, cursor: first.next });
    expect(second.nodes.length).toBeGreaterThan(0);
  });

  it('lookup_returns_incident_edges', async () => {
    const { b, db, store } = await started();
    const awa = entity(store, 'Awa');
    const koffi = entity(store, 'Koffi');
    const orange = store.insertEntity({ name: 'Orange', kind: 'organization', aliases: [], seenAt: T0, ...CLEAN });
    const ep = episode(store, 'Awa et Koffi');
    store.addMentions(ep, [awa, koffi], T0);
    store.addFact({
      subjectId: awa,
      predicate: 'works_at',
      objectEntityId: orange,
      objectValue: null,
      statement: 'Awa travaille chez Orange',
      level: 'semantic',
      exclusive: true,
      validFrom: T0,
      validTo: null,
      confidence: 0.8,
      importance: 0.5,
      ...CLEAN,
      extractor: 'test',
      episodeId: ep,
    });
    const gone = entity(store, 'Jean-Christophe Dupont');
    coMention(db, awa, gone);
    await b.call('memory.forget', { targets: [{ kind: 'entity', id: gone }] });

    const res = await graph(b, { ids: [`entity:${awa}`, `entity:${gone}`] });
    expect(ids(res.nodes)).toEqual([`entity:${awa}`]);
    expect(res.next).toBeNull();
    expect(res.truncated).toBeUndefined();
    expect(new Set(res.edges.map((e) => e.kind))).toEqual(new Set(['fact', 'mention', 'co_mention']));
    for (const e of res.edges) {
      expect([e.source, e.target]).toContain(`entity:${awa}`);
      expect([e.source, e.target]).not.toContain(`entity:${gone}`);
    }
  });

  it('lookup_truncates_by_bytes', async () => {
    const { b, db, store } = await started();
    const awa = entity(store, 'Awa');
    db.raw.transaction(() => {
      const link = db.raw.prepare('INSERT INTO episode_entities (episode_id, entity_id, count) VALUES (?, ?, 1)');
      for (let i = 0; i < 20_000; i++) link.run(episode(store, `Moment ${i}`, T0 - i * 60_000), awa);
    })();
    const res = await graph(b, { ids: [`entity:${awa}`] });
    expect(res.truncated).toBe(true);
    expect(res.edges.length).toBeGreaterThan(0);
    expect(res.edges.length).toBeLessThan(20_000);
    expect(frame(res)).toBeLessThan(1_000_000);

    // A snapshot spreads the same edges over pages, each under the frame budget.
    const pages = await loadAll(b, {});
    const edges = pages.flatMap((p) => ids(p.edges));
    expect(edges).toHaveLength(20_000);
    expect(new Set(edges).size).toBe(20_000);
    for (const p of pages) expect(frame(p)).toBeLessThan(1_000_000);
  }, 120_000);

  it('snapshot_ttl_and_max', async () => {
    const { b, store, clock } = await started();
    for (let i = 0; i < 20; i++) entity(store, `Personne ${i}`);
    const a = await graph(b, { limit: 5 });
    const c = await graph(b, { limit: 5 });
    const d = await graph(b, { limit: 5 });
    expect(await error(b, { limit: 5, cursor: a.next })).toBe('snapshot_expired');
    expect(await error(b, { limit: 5, cursor: c.next })).toBeUndefined();
    // Each page refreshes the TTL; 121 s idle expires it.
    clock.now += 119_000;
    const d2 = await graph(b, { limit: 5, cursor: d.next });
    clock.now += 119_000;
    expect(await error(b, { limit: 5, cursor: d2.next })).toBeUndefined();
    clock.now += 121_000;
    expect(await error(b, { limit: 5, cursor: d2.next })).toBe('snapshot_expired');
    expect(await error(b, { cursor: 'not-a-cursor' })).toBe('invalid cursor');
  });
});
