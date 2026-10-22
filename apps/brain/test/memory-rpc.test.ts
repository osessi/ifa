import { existsSync, mkdirSync, readFileSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { Db } from '../src/db/open.js';
import { extractEpisode } from '../src/memory/extract.js';
import { forgetLater } from '../src/memory/forget.js';
import { MemoryStore, SELF_ENTITY_ID } from '../src/memory/store.js';
import { setSetting } from '../src/settings/store.js';
import { ECO, DEEPSEEK, brainHarness, finished, until, type Brain } from './fakes/brainRpc.js';
import { FakeModel, say } from './fakes/fakeModel.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();
const { brain, ready } = brainHarness(tmp);
const DAY = 86_400_000;
const T0 = Date.UTC(2026, 9, 1, 12);
const CLEAN = { localOnly: false, tainted: false };

async function started(opts: Parameters<typeof brain>[0] = {}): Promise<{ b: Brain; db: Db; store: MemoryStore }> {
  const b = brain(opts);
  await ready(b);
  const db = b.ctx.db!;
  return { b, db, store: new MemoryStore(db, () => T0) };
}

function episode(store: MemoryStore, content: string, ts = T0, source: 'conversation' | 'remember' = 'conversation'): string {
  return store.createEpisode({
    ts,
    endedAt: ts + 1000,
    source,
    title: content.slice(0, 40),
    content,
    importance: 0.5,
    ...CLEAN,
    extraction: 'skipped',
  });
}

function fact(store: MemoryStore, statement: string, o: { episodeId?: string; object?: string | null; ts?: number; exclusive?: boolean; predicate?: string } = {}): string {
  const episodeId = o.episodeId ?? episode(store, statement, o.ts);
  return store.addFact({
    subjectId: store.ensureSelf(),
    predicate: o.predicate ?? 'note',
    objectEntityId: o.object ?? null,
    objectValue: o.object ? null : statement,
    statement,
    level: 'semantic',
    exclusive: o.exclusive ?? false,
    validFrom: o.ts ?? null,
    validTo: null,
    confidence: 0.8,
    importance: 0.5,
    ...CLEAN,
    extractor: 'test',
    episodeId,
  }).id;
}

const entity = (store: MemoryStore, name: string, at = T0) =>
  store.insertEntity({ name, kind: 'person', aliases: [], seenAt: at, ...CLEAN });

const notified = (b: Brain, method: string) => b.written.filter((m) => m.method === method && m.id === undefined).map((m) => m.params);

describe('memory RPC', () => {
  it('memory_methods_need_init', async () => {
    const b = brain();
    for (const method of ['memory.list', 'memory.stats', 'memory.graph', 'memory.forget']) {
      const params = method === 'memory.list' ? { kind: 'fact' } : method === 'memory.forget' ? { targets: [{ kind: 'fact', id: 'x' }] } : {};
      const res = await b.call(method, params);
      expect(res.error?.code, method).toBe(-32001);
    }
  });

  it('list_paginates_stably', async () => {
    const { b, db, store } = await started();
    const ids = Array.from({ length: 120 }, (_, i) => fact(store, `Fait numéro ${i}`, { ts: T0 + (i % 7) * 1000 }));
    // Pending forget: hidden at once.
    forgetLater({ db, index: null, now: () => T0 }, [{ kind: 'fact', id: ids[3]! }], 'agent');
    const seen: string[] = [];
    let cursor: string | undefined;
    let pages = 0;
    do {
      const res = (await b.call('memory.list', { kind: 'fact', limit: 50, ...(cursor ? { cursor } : {}) })).result;
      seen.push(...res.items.map((r: { id: string }) => r.id));
      cursor = res.next ?? undefined;
      pages++;
    } while (cursor);
    expect(pages).toBe(3);
    expect(new Set(seen).size).toBe(seen.length);
    expect(new Set(seen)).toEqual(new Set(ids.filter((_, i) => i !== 3)));
    // A bad cursor is a parameter error.
    expect((await b.call('memory.list', { kind: 'fact', cursor: 'pas-un-curseur' })).error?.code).toBe(-32602);
  });

  it('list_and_get_stay_under_the_frame_budget', async () => {
    const { b, store } = await started();
    const big = 'é'.repeat(15_000);
    for (let i = 0; i < 80; i++) episode(store, `${i} ${big}`, T0 + i);
    const res = await b.call('memory.list', { kind: 'episode', limit: 200 });
    expect(Buffer.byteLength(JSON.stringify(res))).toBeLessThan(1_000_000);
    expect(res.result.next).not.toBeNull();
    const person = entity(store, 'Awa');
    const eps = (await b.call('memory.list', { kind: 'episode', limit: 60 })).result.items.map((r: { id: string }) => r.id);
    store.addMentions(eps[0], [person], T0);
    for (const e of eps.slice(0, 50)) store.addMentions(e, [person], T0);
    const got = await b.call('memory.get', { kind: 'entity', id: person });
    expect(Buffer.byteLength(JSON.stringify(got))).toBeLessThan(1_000_000);
    expect(got.result.episodes.length).toBeGreaterThan(0);
  });

  it('update_fact_marks_user_edited', async () => {
    const { b, db, store } = await started();
    const id = fact(store, 'Awa travaille chez Orange');
    db.raw
      .prepare(
        `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, created_at)
         VALUES ('s1', 'day', '2026-10-01', ?, 'Ce jour-là : Awa travaille chez Orange.', '{}', ?)`,
      )
      .run(T0 + DAY, T0 + DAY);
    const res = await b.call('memory.update', { kind: 'fact', id, patch: { statement: 'Awa travaille chez Sonatel' } });
    expect(res.result).toEqual({ ok: true });
    const got = (await b.call('memory.get', { kind: 'fact', id })).result;
    expect(got.record).toMatchObject({ kind: 'fact', statement: 'Awa travaille chez Sonatel', userEdited: true, confidence: 1 });
    const search = async (query: string) => (await b.call('memory.search', { query, kinds: ['fact'] })).result.hits.map((h: { id: string }) => h.id);
    expect(await search('Sonatel')).toContain(id);
    expect(await search('Orange')).not.toContain(id);
    // A summary quoting the old statement is written again.
    expect(db.raw.prepare("SELECT stale FROM summaries WHERE id = 's1'").get()).toEqual({ stale: 1 });
    const audit = db.raw.prepare("SELECT payload_json AS p FROM audit_log WHERE action = 'memory.edit'").all() as { p: string }[];
    expect(audit.map((a) => JSON.parse(a.p))).toEqual([{ kind: 'fact', id, fields: ['statement'] }]);
    expect(audit[0]!.p).not.toContain('Sonatel');
    // validTo before validFrom is refused.
    expect((await b.call('memory.update', { kind: 'fact', id, patch: { validFrom: T0, validTo: T0 - 1 } })).error?.code).toBe(-32602);
    expect((await b.call('memory.update', { kind: 'fact', id: 'inconnu', patch: { statement: 'x' } })).error?.code).toBe(-32602);
  });

  it('entity_rename_keeps_alias', async () => {
    const { b, store } = await started();
    const id = entity(store, 'Awa D.');
    await b.call('memory.update', { kind: 'entity', id, patch: { name: 'Awa Diop', entityKind: 'person' } });
    const got = (await b.call('memory.get', { kind: 'entity', id })).result.record;
    expect(got).toMatchObject({ name: 'Awa Diop', aliases: ['Awa D.'] });
    expect(store.findEntity('awa d', 'person') ?? store.findEntity('awa d.', 'person')).toBe(id);
    const hits = (await b.call('memory.search', { query: 'Diop', kinds: ['entity'] })).result.hits;
    expect(hits.map((h: { id: string }) => h.id)).toContain(id);
  });

  it('episode_edit_locks_importance', async () => {
    const { b, db, store } = await started();
    const id = episode(store, 'Réunion budget');
    await b.call('memory.update', { kind: 'episode', id, patch: { importance: 0.9, title: 'Budget 2027' } });
    expect(db.raw.prepare('SELECT importance, title, user_edited AS u FROM episodes WHERE id = ?').get(id)).toEqual({
      importance: 0.9,
      title: 'Budget 2027',
      u: 1,
    });
    expect((await b.call('memory.pin', { kind: 'episode', id, pinned: true })).result).toEqual({ ok: true });
    expect((await b.call('memory.get', { kind: 'episode', id })).result.record).toMatchObject({ pinned: true, effectiveImportance: 1 });
    expect((await b.call('memory.pin', { kind: 'summary', id: 'x', pinned: true })).result).toEqual({ ok: false });
  });

  it('graph_has_time_and_types', async () => {
    // A fixed clock: decay is computed at read time.
    const { b, db, store } = await started({ now: () => new Date(T0 + 3 * DAY) });
    const awa = entity(store, 'Awa', T0);
    const orange = entity(store, 'Orange', T0);
    const sonatel = entity(store, 'Sonatel', T0 + DAY);
    const ep1 = episode(store, 'Awa chez Orange', T0);
    const ep2 = episode(store, 'Awa chez Sonatel', T0 + 2 * DAY);
    store.addMentions(ep1, [awa, orange], T0);
    store.addMentions(ep2, [awa, sonatel], T0 + 2 * DAY);
    store.noteSeen(awa, T0 + 2 * DAY, CLEAN);
    const old = fact(store, 'Awa travaille chez Orange', { episodeId: ep1, object: orange, ts: T0, exclusive: true, predicate: 'works_at' });
    // Subject Awa: rewrite subject for both facts.
    db.raw.prepare('UPDATE facts SET subject_id = ? WHERE id = ?').run(awa, old);
    const cur = fact(store, 'Awa travaille chez Sonatel', { episodeId: ep2, object: sonatel, ts: T0 + 2 * DAY, exclusive: true, predicate: 'works_at' });
    db.raw.prepare('UPDATE facts SET subject_id = ? WHERE id = ?').run(awa, cur);
    db.raw.prepare("UPDATE facts SET status = 'superseded', superseded_by = ?, valid_to = ? WHERE id = ?").run(cur, T0 + 2 * DAY, old);
    fact(store, 'Le code est 1234'); // literal value: not an edge
    db.raw
      .prepare(
        `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, created_at)
         VALUES ('s1', 'day', '2026-10-01', ?, 'Awa a parlé d’Orange.', '{}', ?)`,
      )
      .run(T0 + DAY, T0 + DAY);
    db.raw.prepare("INSERT INTO summary_episodes (summary_id, episode_id) VALUES ('s1', ?)").run(ep1);
    store.indexDoc('summary', 's1', 'Awa a parlé d’Orange.', T0 + DAY, CLEAN);

    const res = (await b.call('memory.graph', {})).result;
    const kinds = new Set(res.nodes.map((n: { kind: string }) => n.kind));
    expect(kinds).toEqual(new Set(['entity', 'episode', 'summary']));
    for (const n of res.nodes) expect(n.firstAt).toBeLessThanOrEqual(n.lastAt);
    const awaNode = res.nodes.find((n: { id: string }) => n.id === `entity:${awa}`);
    expect(awaNode).toMatchObject({ subkind: 'person', label: 'Awa', firstAt: T0, lastAt: T0 + 2 * DAY });
    const factEdges = res.edges.filter((e: { kind: string }) => e.kind === 'fact');
    expect(factEdges).toHaveLength(2);
    expect(factEdges.find((e: { factId: string }) => e.factId === old)).toMatchObject({
      source: `entity:${awa}`,
      target: `entity:${orange}`,
      label: 'works_at',
      validTo: T0 + 2 * DAY,
    });
    expect(factEdges.find((e: { factId: string }) => e.factId === cur)).toMatchObject({ validTo: null });
    const edgeKinds = new Set(res.edges.map((e: { kind: string }) => e.kind));
    expect(edgeKinds).toEqual(new Set(['fact', 'mention', 'co_mention', 'summarizes']));
    const nodeIds = new Set(res.nodes.map((n: { id: string }) => n.id));
    for (const e of res.edges) expect(nodeIds.has(e.source) && nodeIds.has(e.target)).toBe(true);
    // Deterministic.
    expect(JSON.stringify((await b.call('memory.graph', {})).result)).toBe(JSON.stringify(res));
    // Range overlap: the second episode only (and what it touches).
    const late = (await b.call('memory.graph', { from: T0 + DAY + 1 })).result;
    expect(late.nodes.map((n: { id: string }) => n.id)).not.toContain(`episode:${ep1}`);
    expect(late.nodes.map((n: { id: string }) => n.id)).toContain(`episode:${ep2}`);
    // minImportance: pinned items only at 1.
    db.raw.prepare('UPDATE entities SET pinned = 1 WHERE id = ?').run(sonatel);
    const top = (await b.call('memory.graph', { minImportance: 1 })).result;
    expect(top.nodes.map((n: { id: string }) => n.id)).toEqual([`entity:${sonatel}`]);
  });

  it('graph_limit_and_cursor', async () => {
    const { b, db, store } = await started();
    db.raw.transaction(() => {
      for (let i = 0; i < 6_000; i++) entity(store, `Personne ${i}`, T0 + i);
    })();
    const all = (await b.call('memory.stats', {})).result.entities;
    const seen = new Set<string>();
    const first = (await b.call('memory.graph', { limit: 5000 })).result;
    expect(first.nodes.length).toBeLessThanOrEqual(5000);
    expect(first.next).not.toBeNull();
    let page = first;
    let pages = 1;
    for (;;) {
      for (const n of page.nodes) {
        expect(seen.has(n.id)).toBe(false);
        seen.add(n.id);
      }
      if (!page.next) break;
      page = (await b.call('memory.graph', { limit: 5000, cursor: page.next })).result;
      pages++;
    }
    expect(seen.size).toBe(all);
    expect(pages).toBeGreaterThanOrEqual(2);
    // The default page is at most 2000 nodes.
    expect((await b.call('memory.graph', {})).result.nodes.length).toBeLessThanOrEqual(2000);
  }, 60_000);

  it('export_writes_private_file', async () => {
    const { b, db, store } = await started();
    const a = entity(store, 'Awa');
    db.raw.prepare("INSERT INTO entity_aliases (entity_id, alias, alias_norm) VALUES (?, 'A. Diop', 'a diop')").run(a);
    const f = fact(store, 'Awa travaille chez Sonatel');
    db.raw.prepare("INSERT INTO activity (app, bundle_id, title, started_at, ended_at) VALUES ('Safari', 'com.apple.Safari', 'x', ?, ?)").run(T0, T0 + 60_000);
    const dir = tmp();
    const path = join(dir, 'export.json');
    const res = await b.call('memory.export', { path, includeActivity: true });
    expect(res.result.counts).toEqual({ episodes: 1, facts: 1, entities: 2, summaries: 0, activity: 1 });
    expect(statSync(path).mode & 0o777).toBe(0o600);
    const data = JSON.parse(readFileSync(path, 'utf8'));
    expect(data).toMatchObject({ format: 'ifa-memory', version: 1 });
    expect(data.entities.find((e: { id: string }) => e.id === a).aliases).toEqual(['A. Diop']);
    expect(data.facts[0]).toMatchObject({ id: f, sourceEpisodeIds: [expect.any(String)] });
    expect(data.activity).toHaveLength(1);
    expect(data.entities.map((e: { id: string }) => e.id)).toContain(SELF_ENTITY_ID);
    // Without activity.
    const res2 = await b.call('memory.export', { path: join(dir, 'sans.json'), includeActivity: false });
    expect(res2.result.counts.activity).toBe(0);
    expect(JSON.parse(readFileSync(join(dir, 'sans.json'), 'utf8')).activity).toBeUndefined();
    // Refused paths.
    expect((await b.call('memory.export', { path: 'relatif.json', includeActivity: false })).error?.code).toBe(-32602);
    expect((await b.call('memory.export', { path: join(dir, 'x.txt'), includeActivity: false })).error?.code).toBe(-32602);
    const audit = db.raw.prepare("SELECT payload_json AS p FROM audit_log WHERE action = 'memory.export'").all() as { p: string }[];
    expect(audit).toHaveLength(2);
    expect(JSON.parse(audit[0]!.p)).toEqual({ counts: res.result.counts, includeActivity: true });
    expect(audit[0]!.p).not.toContain('export.json');
  });

  it('export_records_the_core_authorization', async () => {
    const { b, db } = await started();
    const path = join(tmp(), 'export.json');
    await b.call('memory.export', { path, includeActivity: false, authorization: 'biometric' });
    const audit = db.raw.prepare("SELECT payload_json AS p FROM audit_log WHERE action = 'memory.export'").all() as { p: string }[];
    expect(JSON.parse(audit.at(-1)!.p)).toMatchObject({ includeActivity: false, authorization: 'biometric' });
  });

  it('screen_time_per_range', async () => {
    const { b, db } = await started();
    const ins = db.raw.prepare('INSERT INTO activity (app, bundle_id, title, started_at, ended_at) VALUES (?, ?, NULL, ?, ?)');
    ins.run('Safari', 'com.apple.Safari', T0, T0 + 30 * 60_000);
    ins.run('Mail', 'com.apple.mail', T0 + DAY, T0 + DAY + 10 * 60_000);
    const res = await b.call('memory.screen_time', { ranges: [{ from: T0 - 1000, to: T0 + DAY - 1000 }, { from: T0 + DAY - 1000, to: T0 + 2 * DAY }] });
    expect(res.result.days).toEqual([
      { from: T0 - 1000, to: T0 + DAY - 1000, totalMinutes: 30, apps: [{ app: 'Safari', bundleId: 'com.apple.Safari', minutes: 30 }] },
      { from: T0 + DAY - 1000, to: T0 + 2 * DAY, totalMinutes: 10, apps: [{ app: 'Mail', bundleId: 'com.apple.mail', minutes: 10 }] },
    ]);
    expect((await b.call('memory.screen_time', { ranges: [] })).error?.code).toBe(-32602);
  });

  it('export_never_follows_a_planted_part_and_cleans_up', async () => {
    const { b, store } = await started();
    fact(store, 'Awa travaille chez Sonatel');
    const dir = tmp();
    const victim = join(dir, 'victim.txt');
    writeFileSync(victim, 'intact');
    const path = join(dir, 'export.json');
    symlinkSync(victim, `${path}.part`);
    expect((await b.call('memory.export', { path, includeActivity: false })).result.counts.facts).toBe(1);
    expect(readFileSync(victim, 'utf8')).toBe('intact');
    expect(statSync(path).mode & 0o777).toBe(0o600);
    // The rename fails (a non-empty directory holds the name): no plain-text `.part` stays behind.
    const blocked = join(dir, 'blocked.json');
    mkdirSync(join(blocked, 'inside'), { recursive: true });
    expect((await b.call('memory.export', { path: blocked, includeActivity: false })).error).toBeDefined();
    expect(existsSync(`${blocked}.part`)).toBe(false);
  });

  it('pending_forget_summaries_are_hidden', async () => {
    const { b, db, store } = await started();
    const SECRET = 'Awa a confié le code zorblax';
    const ep = episode(store, SECRET);
    db.raw
      .prepare(
        `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, local_only, tainted, model, stale, created_at)
         VALUES ('sum-1', 'day', '2026-10-01', ?, ?, '{}', 0, 0, 'm', 0, ?)`,
      )
      .run(T0 + DAY, SECRET, T0);
    db.raw.prepare("INSERT INTO summary_episodes (summary_id, episode_id) VALUES ('sum-1', ?)").run(ep);
    store.indexDoc('summary', 'sum-1', SECRET, T0, CLEAN);
    expect((await b.call('memory.list', { kind: 'summary' })).result.items).toHaveLength(1);
    // « oublie ça »: the undo window is open, the summary's text is still stored.
    forgetLater({ db, index: null, now: () => T0 }, [{ kind: 'episode', id: ep }], 'agent');
    const path = join(tmp(), 'export.json');
    const res = await b.call('memory.export', { path, includeActivity: false });
    expect(res.result.counts.summaries).toBe(0);
    expect(readFileSync(path, 'utf8')).not.toContain('zorblax');
    expect((await b.call('memory.list', { kind: 'summary' })).result.items).toEqual([]);
    expect((await b.call('memory.get', { kind: 'summary', id: 'sum-1' })).error).toBeDefined();
    expect(JSON.stringify((await b.call('memory.graph', { from: 0, to: T0 + 10 * DAY })).result)).not.toContain('sum-1');
    expect((await b.call('memory.stats', {})).result.summaries).toBe(0);
  });

  it('local_only_policy_reflags_stored_items', async () => {
    const { b, db, store } = await started();
    const ep = store.createEpisode({
      ts: T0,
      endedAt: T0 + 1000,
      source: 'conversation',
      title: 'Awa chez Sonatel',
      content: 'Awa travaille chez Sonatel',
      importance: 0.5,
      ...CLEAN,
      extraction: 'pending',
    });
    const f = fact(store, 'Awa travaille chez Sonatel', { episodeId: ep });
    db.raw
      .prepare(
        `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, local_only, tainted, model, stale, created_at)
         VALUES ('sum-1', 'day', '2026-10-01', ?, 'Awa', '{}', 0, 0, 'm', 0, ?)`,
      )
      .run(T0 + DAY, T0);
    db.raw.prepare("INSERT INTO summary_episodes (summary_id, episode_id) VALUES ('sum-1', ?)").run(ep);
    store.indexDoc('summary', 'sum-1', 'Awa', T0, CLEAN);
    const other = episode(store, 'Note à part', T0, 'remember');
    expect((await b.call('settings.set', { key: 'privacy.local_only_sources', value: ['conversations'] })).result).toEqual({ ok: true });
    const flag = (table: string, id: string) => (db.raw.prepare(`SELECT local_only AS l FROM ${table} WHERE id = ?`).get(id) as { l: number }).l;
    expect([flag('episodes', ep), flag('facts', f), flag('summaries', 'sum-1'), flag('episodes', other)]).toEqual([1, 1, 1, 1]);
    const docs = db.raw.prepare('SELECT count(*) AS n FROM memory_docs WHERE local_only = 0 AND kind != \'entity\'').get() as { n: number };
    expect(docs.n).toBe(0);
    // Extraction never goes online for it now.
    const online = new FakeModel([say('{}')], { modelId: 'cloud-x' });
    const out = await extractEpisode(ep, {
      db,
      store,
      env: { mode: 'auto', offline: () => null, online: async () => online },
      signal: new AbortController().signal,
      now: () => T0,
      timeZone: 'Europe/Paris',
    });
    expect(out.state).toBe('waiting_local');
    expect(online.requests).toHaveLength(0);
    // Taking the source off the list does not un-flag anything.
    await b.call('settings.set', { key: 'privacy.local_only_sources', value: [] });
    expect(flag('episodes', ep)).toBe(1);
  });

  it('forget_rpc_is_immediate', async () => {
    const { b, db, store } = await started();
    const f = fact(store, 'Le code du portail est 1234');
    const before = b.written.length;
    const res = await b.call('memory.forget', { targets: [{ kind: 'fact', id: f }] });
    expect(res.result).toMatchObject({ facts: 1 });
    expect(db.raw.prepare('SELECT count(*) AS n FROM facts WHERE id = ?').get(f)).toEqual({ n: 0 });
    const changed = b.written.slice(before).filter((m) => m.method === 'memory.changed');
    expect(changed).toHaveLength(1);
    expect(changed[0]!.params.deleted).toContain(f);
  });

  it('agent_forget_and_undo_refresh_windows', async () => {
    const { b } = await started();
    const changes = (from: number) => b.written.slice(from).filter((m) => m.method === 'memory.changed');
    let before = b.written.length;
    // The agent's « oublie ça » and its undo kick the service as the tools do.
    b.ctx.memory!.kick('forget');
    expect(changes(before)).toHaveLength(1);
    expect(changes(before)[0]!.params).toMatchObject({ full: true, upserted: [], deleted: [] });
    before = b.written.length;
    b.ctx.memory!.kick('restore');
    expect(changes(before)).toHaveLength(1);
    expect(changes(before)[0]!.params).toMatchObject({ full: true });
  });

  it('merges_and_merge', async () => {
    const { b, db, store } = await started();
    const a = entity(store, 'Awa Diop');
    const c = entity(store, 'A. Diop');
    const [x, y] = [a, c].sort();
    db.raw
      .prepare("INSERT INTO merge_candidates (entity_a, entity_b, score, reason, created_at) VALUES (?, ?, 0.9, 'initials', ?)")
      .run(x, y, T0);
    const { candidates } = (await b.call('memory.merges', {})).result;
    expect(candidates).toHaveLength(1);
    expect(candidates[0]).toMatchObject({ reason: 'initials', a: { kind: 'entity', id: x }, b: { kind: 'entity', id: y } });
    expect((await b.call('memory.merge', { candidateId: candidates[0].id, decision: 'merge', keep: 'b' })).result).toEqual({ ok: true });
    expect(db.raw.prepare('SELECT id FROM entities WHERE id IN (?, ?)').all(a, c)).toEqual([{ id: y }]);
    expect((await b.call('memory.merge', { candidateId: candidates[0].id, decision: 'reject' })).result).toEqual({ ok: false });
  });

  it('stats_reports_fts_only_without_model', async () => {
    const { b, store } = await started();
    fact(store, 'Awa travaille chez Sonatel');
    const s = (await b.call('memory.stats', {})).result;
    expect(s).toMatchObject({ episodes: 1, facts: 1, entities: 1, summaries: 0, vectors: 0, embeddingModel: null, embeddingState: 'absent', mode: 'fts_only' });
    expect(s.documents).toBe(3);
    expect((await b.call('memory.search', { query: 'Sonatel' })).result.mode).toBe('fts_only');
  });

  it('stats_reports_storage', async () => {
    const { b, db } = await started();
    setSetting(db, 'memory.storage_history', [{ day: '2026-10-20', bytes: 1234 }]);
    const s = (await b.call('memory.stats', {})).result;
    expect(s.dbBytes).toBe(statSync(db.path).size);
    expect(s.storageHistory).toEqual([{ day: '2026-10-20', bytes: 1234 }]);
  });

  it('stats_report_the_saved_pressure', async () => {
    const { b, db } = await started();
    expect((await b.call('memory.stats', {})).result.pressure).toBeNull();
    const p = { state: 'stalled', reason: 'disk', freeDiskBytes: 512 * 1024 ** 2, dbBytes: 10, minFreeBytes: 5 * 1024 ** 3, maxDbBytes: null } as const;
    b.ctx.memory!.notifyPressure(p);
    // Saved: a window opened later (or after a restart) reads it.
    expect((await b.call('memory.stats', {})).result.pressure).toEqual(p);
    b.ctx.memory!.notifyPressure({ ...p, state: 'relieved', reason: null });
    expect((await b.call('memory.stats', {})).result.pressure).toBeNull();
    // Anything malformed reads as no pressure.
    setSetting(db, 'memory.pressure_last', { state: 'stalled', reason: 'disk' });
    expect((await b.call('memory.stats', {})).result.pressure).toBeNull();
  });

  it('agent_turns_use_memory', async () => {
    const cloud = new FakeModel([say('Chez Sonatel.')]);
    const { b, store } = await started({ cloud: { [DEEPSEEK]: cloud } });
    fact(store, 'Awa travaille chez Sonatel');
    const { turnId } = (await b.call('agent.ask', { text: 'où travaille Awa ?', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    // Auto recall in the request, memory tools offered.
    const req = cloud.requests[0]!;
    expect(JSON.stringify(req.messages)).toContain('Awa travaille chez Sonatel');
    expect(req.tools.map((t) => t.name)).toEqual(expect.arrayContaining(['memory_search', 'memory_remember', 'memory_forget', 'screen_time']));
    // The turn is captured as an episode (off the response path).
    await until(
      () => (b.ctx.db!.raw.prepare("SELECT count(*) AS n FROM episodes WHERE turn_id = ?").get(turnId) as { n: number }).n === 1,
      'épisode capturé',
    );
    expect(ECO).toBeDefined();
  });

  it('pressure_reaches_core_and_voice', async () => {
    const { b } = await started();
    const p = { state: 'stalled', reason: 'disk', freeDiskBytes: 512 * 1024 ** 2, dbBytes: 10, minFreeBytes: 5 * 1024 ** 3, maxDbBytes: null } as const;
    b.ctx.memory!.notifyPressure(p);
    await until(() => notified(b, 'voice.reply').length > 0, 'voix');
    expect(notified(b, 'memory.pressure')).toEqual([p]);
    const [spoken] = notified(b, 'voice.reply');
    expect(spoken.text).toContain('0,5 Go');
    // Voice replies off: the panel only.
    await b.call('settings.set', { key: 'agent.reply_voice', value: false });
    b.ctx.memory!.notifyPressure({ ...p, state: 'relieved', reason: null });
    expect(notified(b, 'memory.pressure')).toHaveLength(2);
    expect(notified(b, 'voice.reply')).toHaveLength(1);
  });
});
