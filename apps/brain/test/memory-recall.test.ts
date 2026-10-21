import { join } from 'node:path';
import type { MemoryItemKind } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import type { Embedder } from '../src/memory/embedding/embedder.js';
import { applyLocalOnlyPolicy, recall, type RecallQuery } from '../src/memory/recall.js';
import { MemoryStore } from '../src/memory/store.js';
import { setSetting } from '../src/settings/store.js';
import { VectorIndex } from '../src/memory/vectors.js';
import { HashEmbedder } from './fakes/hashEmbedder.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const TZ = 'UTC';
/** Tuesday 20 October 2026, noon UTC. */
const NOW = new Date(Date.UTC(2026, 9, 20, 12));
const DAY = 86_400_000;
const CLEAN = { localOnly: false, tainted: false };

interface Env {
  db: Db;
  store: MemoryStore;
  index: VectorIndex;
  embedder: HashEmbedder;
}

function setup(): Env {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  const embedder = new HashEmbedder(64);
  const index = new VectorIndex(db);
  index.ensure({ id: embedder.modelId, dim: embedder.dim });
  return { db, store: new MemoryStore(db, () => NOW.getTime()), index, embedder };
}

/** Embeds every document (what the background indexer does). */
async function embedAll({ db, index, embedder }: Env): Promise<void> {
  const docs = db.raw.prepare('SELECT id, text FROM memory_docs').all() as { id: number; text: string }[];
  const vs = await embedder.embed(
    docs.map((d) => d.text),
    'document',
  );
  db.raw.transaction(() => docs.forEach((d, i) => vs[i] && index.upsert(d.id, vs[i]!)))();
}

function episode(env: Env, content: string, o: { ts?: number; importance?: number; title?: string } & Partial<typeof CLEAN> = {}): string {
  const ts = o.ts ?? NOW.getTime() - DAY;
  return env.store.createEpisode({
    ts,
    endedAt: ts + 60_000,
    source: 'conversation',
    title: o.title ?? 'Note',
    content,
    importance: o.importance ?? 0.5,
    localOnly: o.localOnly ?? false,
    tainted: o.tainted ?? false,
    extraction: 'pending',
  });
}

function person(env: Env, name: string): string {
  return env.store.insertEntity({ name, kind: 'person', aliases: [], seenAt: NOW.getTime() - DAY, ...CLEAN });
}

function fact(
  env: Env,
  o: { subject: string; predicate: string; value: string; statement: string; episodeId: string } & Partial<{
    confidence: number;
    exclusive: boolean;
    validFrom: number | null;
  }>,
): string {
  return env.store.addFact({
    subjectId: o.subject,
    predicate: o.predicate,
    objectEntityId: null,
    objectValue: o.value,
    statement: o.statement,
    level: 'semantic',
    exclusive: o.exclusive ?? false,
    validFrom: o.validFrom ?? null,
    validTo: null,
    confidence: o.confidence ?? 0.9,
    importance: 0.5,
    localOnly: false,
    tainted: false,
    extractor: 'test',
    episodeId: o.episodeId,
  }).id;
}

/** Summaries have no writer yet (Task 13): a row plus its document. */
function daySummary(env: Env, dayStart: number, content: string): string {
  const id = `sum-${dayStart}`;
  const key = new Date(dayStart).toISOString().slice(0, 10);
  env.db.raw
    .prepare(
      `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, created_at)
       VALUES (?, 'day', ?, ?, ?, '{}', ?)`,
    )
    .run(id, key, dayStart + DAY, content, dayStart + DAY);
  env.store.indexDoc('summary', id, content, dayStart, CLEAN);
  return id;
}

function run(env: Env, q: RecallQuery, embedder: Embedder | null = env.embedder) {
  return recall(q, { db: env.db, index: env.index, embedder, now: NOW, timeZone: TZ });
}

const ids = (hits: { kind: MemoryItemKind; id: string }[]) => hits.map((h) => h.id);

describe('hybrid recall', () => {
  it('exact_word_and_meaning_fuse', async () => {
    const env = setup();
    const awa = person(env, 'Awa');
    const ep = episode(env, 'réunion avec Awa sur le devis', { title: 'Devis', ts: NOW.getTime() - 10 * DAY });
    const f = fact(env, { subject: awa, predicate: 'works_at', value: 'Sonatel', statement: 'Awa travaille chez Sonatel', episodeId: ep, confidence: 0.95 });
    await embedAll(env);
    const r = await run(env, { query: 'Awa', kinds: ['fact', 'episode'] });
    expect(r.mode).toBe('hybrid');
    expect(r.range).toBeNull();
    expect(ids(r.hits)).toEqual([f, ep]);
    expect(r.hits[0]).toMatchObject({ kind: 'fact', text: 'Awa travaille chez Sonatel', confidence: 0.95, episodeIds: [ep] });
    expect(r.hits[1]).toMatchObject({ kind: 'episode', episodeIds: [ep], confidence: null });
  });

  it('fts_syntax_neutralised', async () => {
    const env = setup();
    episode(env, 'notes about NEAR the river');
    for (const query of ['"', 'NEAR(', 'a OR', '*', 'AND', '")) OR 1=1 --', '^x']) {
      const r = await run(env, { query }, null);
      expect(r.hits.every((h) => h.kind === 'episode')).toBe(true);
    }
    expect((await run(env, { query: 'NEAR(' }, null)).hits).toHaveLength(1);
    expect((await run(env, { query: '"' }, null)).hits).toEqual([]);
  });

  it('fts_only_without_embedder', async () => {
    const env = setup();
    const ep = episode(env, 'facture Sonatel payée');
    const r = await run(env, { query: 'sonatel' }, null);
    expect(r.mode).toBe('fts_only');
    expect(ids(r.hits)).toEqual([ep]);
    // Prefix match for words of 4+ letters, accents folded.
    expect(ids((await run(env, { query: 'fact' }, null)).hits)).toEqual([ep]);
  });

  it('fts_only_when_index_model_differs', async () => {
    const env = setup();
    episode(env, 'facture Sonatel payée');
    const other = new HashEmbedder(32);
    const r = await run(env, { query: 'sonatel' }, other);
    expect(r.mode).toBe('fts_only');
    expect(r.hits).toHaveLength(1);
  });

  it('date_range_from_query', async () => {
    const env = setup();
    const tue13 = Date.UTC(2026, 9, 13);
    const mon19 = Date.UTC(2026, 9, 19);
    const e13 = episode(env, 'réunion budget avec la banque', { ts: tue13 + 10 * 3_600_000 });
    episode(env, 'appel avec le garage', { ts: mon19 + 9 * 3_600_000 });
    const s13 = daySummary(env, tue13, 'Journée: réunion budget.');
    daySummary(env, mon19, 'Journée: garage.');
    await embedAll(env);
    const r = await run(env, { query: "qu'est-ce que j'ai fait mardi" });
    expect(r.range).toEqual({ from: tue13, to: tue13 + DAY });
    expect(ids(r.hits)).toEqual([s13, e13]);
    expect(r.activity).toBeNull();
    // An explicit `when` gives the same range; activity on request.
    const w = await run(env, { query: '', when: 'mardi', includeActivity: true });
    expect(ids(w.hits)).toEqual([s13, e13]);
    expect(w.activity).toEqual({ totalMinutes: 0, apps: [] });
    // Activity is always local-only: never for an online target.
    expect((await run(env, { query: '', when: 'mardi', includeActivity: true, excludeLocalOnly: true })).activity).toBeNull();
  });

  it('date_filtered_search_falls_back_when_empty', async () => {
    const env = setup();
    const ep = episode(env, 'Mardi la fête du quartier', { ts: Date.UTC(2026, 1, 17) });
    const r = await run(env, { query: 'fête mardi' }, null);
    expect(r.range).toBeNull();
    expect(ids(r.hits)).toEqual([ep]);
    // An explicit range is never widened.
    expect((await run(env, { query: 'fête', from: Date.UTC(2026, 9, 1), to: Date.UTC(2026, 9, 2) }, null)).hits).toEqual([]);
  });

  it('temporal_fact_in_past_range', async () => {
    const env = setup();
    const me = env.store.ensureSelf();
    const e25 = episode(env, 'je vis à Cotonou', { ts: Date.UTC(2025, 2, 1) });
    const e26 = episode(env, "j'ai déménagé à Porto-Novo", { ts: Date.UTC(2026, 2, 1) });
    const cot = fact(env, { subject: me, predicate: 'lives_in', value: 'Cotonou', statement: "J'habite à Cotonou", episodeId: e25, exclusive: true, validFrom: Date.UTC(2025, 0, 1) });
    const pn = fact(env, { subject: me, predicate: 'lives_in', value: 'Porto-Novo', statement: "J'habite à Porto-Novo", episodeId: e26, exclusive: true, validFrom: Date.UTC(2026, 1, 1) });
    expect(env.store.getFact(cot)!.status).toBe('superseded');
    await embedAll(env);
    expect(ids((await run(env, { query: 'habite', kinds: ['fact'] })).hits)).toEqual([pn]);
    const past = await run(env, { query: 'habite', kinds: ['fact'], when: 'en 2025' });
    expect(past.range).toEqual({ from: Date.UTC(2025, 0, 1), to: Date.UTC(2026, 0, 1) });
    expect(ids(past.hits)).toEqual([cot]);
  });

  it('graph_expansion_adds_facts', async () => {
    const env = setup();
    const kofi = person(env, 'Kofi');
    const ep = episode(env, 'il a appelé ce matin');
    const f = fact(env, { subject: kofi, predicate: 'works_at', value: 'MTN', statement: 'travaille chez MTN', episodeId: ep });
    const r = await run(env, { query: 'Kofi' }, null);
    expect(ids(r.hits)).toEqual([kofi, f]);
    expect(r.hits[1]!.score).toBeLessThan(r.hits[0]!.score);
  });

  it('forgotten_items_hidden', async () => {
    const env = setup();
    const ep = episode(env, 'quetzalbravo secret');
    await embedAll(env);
    env.db.raw.prepare('UPDATE episodes SET forget_at = ? WHERE id = ?').run(NOW.getTime() + 600_000, ep);
    expect((await run(env, { query: 'quetzalbravo' })).hits).toEqual([]);
    expect((await run(env, { query: 'quetzalbravo' }, null)).hits).toEqual([]);
    expect((await run(env, { query: '', when: 'hier' })).hits).toEqual([]);
  });

  it('privacy_filters', async () => {
    const env = setup();
    const local = episode(env, 'zorglub au marché', { localOnly: true });
    const bad = episode(env, 'zorglub dans un mail', { tainted: true });
    const ok = episode(env, 'zorglub ordinaire');
    await embedAll(env);
    const all = await run(env, { query: 'zorglub' });
    expect(new Set(ids(all.hits))).toEqual(new Set([local, bad, ok]));
    expect(all.hits.find((h) => h.id === local)!.localOnly).toBe(true);
    expect(all.hits.find((h) => h.id === bad)!.tainted).toBe(true);
    const online = await run(env, { query: 'zorglub', excludeLocalOnly: true, excludeTainted: true });
    expect(ids(online.hits)).toEqual([ok]);
  });

  it('local_only_follows_the_current_policy', async () => {
    const env = setup();
    const ep = episode(env, 'zorglub au marché');
    const awa = person(env, 'Zorglub');
    env.store.addMentions(ep, [awa], NOW.getTime() - DAY);
    const f = fact(env, { subject: awa, predicate: 'lieu', value: 'marché', statement: 'Zorglub va au marché', episodeId: ep });
    daySummary(env, NOW.getTime() - DAY, 'Journée zorglub');
    env.db.raw.prepare('INSERT INTO summary_episodes (summary_id, episode_id) VALUES (?, ?)').run(`sum-${NOW.getTime() - DAY}`, ep);
    await embedAll(env);
    expect((await run(env, { query: 'zorglub marché', excludeLocalOnly: true })).hits.length).toBeGreaterThan(0);
    // Conversations made local-only after they were stored: what came from them is local-only now.
    setSetting(env.db, 'privacy.local_only_sources', ['whatsapp', 'conversations']);
    expect((await run(env, { query: 'zorglub marché', excludeLocalOnly: true })).hits).toEqual([]);
    const all = await run(env, { query: 'zorglub marché' });
    expect(new Set(ids(all.hits))).toEqual(new Set([ep, awa, f, `sum-${NOW.getTime() - DAY}`]));
    expect(all.hits.every((h) => h.localOnly)).toBe(true);
    // A fact's source episode ids obey it too.
    const hit = (await run(env, { query: 'zorglub', excludeLocalOnly: true, kinds: ['fact'] })).hits;
    expect(hit).toEqual([]);
  });

  it('whatsapp_policy_flags_recap_and_capture_episodes', () => {
    const env = setup();
    const ts = NOW.getTime() - DAY;
    const of = (source: 'recap' | 'capture') =>
      env.store.createEpisode({ ts, endedAt: ts + 1, source, title: 'Note', content: 'x', importance: 0.5, localOnly: false, tainted: false, extraction: 'pending' });
    const [recap, capture, conv] = [of('recap'), of('capture'), episode(env, 'y')];
    // WhatsApp is local by default: kinds that can carry its content are flagged; conversations keep their own flags.
    applyLocalOnlyPolicy(env.db);
    const flag = (id: string) => (env.db.raw.prepare('SELECT local_only AS f FROM episodes WHERE id = ?').get(id) as { f: number }).f;
    expect([flag(recap), flag(capture), flag(conv)]).toEqual([1, 1, 0]);
  });

  it('decay_orders_ties', async () => {
    const env = setup();
    const old = episode(env, 'rendez-vous dentiste', { ts: NOW.getTime() - 730 * DAY });
    const recent = episode(env, 'rendez-vous dentiste', { ts: NOW.getTime() - DAY });
    await embedAll(env);
    expect(ids((await run(env, { query: 'dentiste' })).hits)).toEqual([recent, old]);
    env.db.raw.prepare('UPDATE episodes SET pinned = 1 WHERE id = ?').run(old);
    expect(ids((await run(env, { query: 'dentiste' })).hits)).toEqual([old, recent]);
  });

  it('touch_only_on_request', async () => {
    const env = setup();
    const ep = episode(env, 'baobab géant');
    const count = () => env.store.getEpisode(ep)!.accessCount;
    await run(env, { query: 'baobab' });
    expect(count()).toBe(0);
    await run(env, { query: 'baobab', touch: true });
    expect(count()).toBe(1);
    expect(env.store.getEpisode(ep)!.lastAccessAt).toBe(NOW.getTime());
  });

  it('source_ids_respect_privacy', async () => {
    const env = setup();
    const ama = person(env, 'Amadou');
    const clean = episode(env, 'déjeuner tranquille', { ts: NOW.getTime() - 3 * DAY });
    const local = episode(env, 'message WhatsApp privé', { ts: NOW.getTime() - 2 * DAY, localOnly: true });
    const bad = episode(env, 'mail douteux reçu', { ts: NOW.getTime() - DAY, tainted: true });
    env.store.addMentions(clean, [ama], NOW.getTime());
    env.store.addMentions(local, [ama], NOW.getTime());
    env.store.addMentions(bad, [ama], NOW.getTime());
    const f = fact(env, { subject: ama, predicate: 'plays', value: 'kora', statement: 'Amadou joue de la kora', episodeId: clean });
    env.db.raw.prepare('INSERT INTO fact_sources (fact_id, episode_id) VALUES (?, ?), (?, ?)').run(f, local, f, bad);
    const day = Date.UTC(2026, 9, 17);
    const sum = daySummary(env, day, 'Journée avec Amadou');
    env.db.raw.prepare('INSERT INTO summary_episodes (summary_id, episode_id) VALUES (?, ?), (?, ?), (?, ?)').run(sum, clean, sum, local, sum, bad);
    const sources = async (filtered: boolean) => {
      const r = await run(env, { query: 'Amadou', ...(filtered && { excludeLocalOnly: true, excludeTainted: true }) }, null);
      return Object.fromEntries(r.hits.map((h) => [h.kind, new Set(h.episodeIds)]));
    };
    const all = await sources(false);
    for (const kind of ['entity', 'fact', 'summary']) expect(all[kind]).toEqual(new Set([clean, local, bad]));
    const onlyClean = await sources(true);
    for (const kind of ['entity', 'fact', 'summary']) expect(onlyClean[kind]).toEqual(new Set([clean]));
  });

  it('explicit_ranges_never_widened', async () => {
    const env = setup();
    const old = episode(env, 'fête du quartier', { ts: Date.UTC(2026, 1, 17) });
    expect((await run(env, { query: 'fête', when: 'mardi' }, null)).hits).toEqual([]);
    // A from-only range is open-ended.
    const r = await run(env, { query: 'fête', from: Date.UTC(2026, 0, 1) }, null);
    expect(r.range).toEqual({ from: Date.UTC(2026, 0, 1), to: Number.MAX_SAFE_INTEGER });
    expect(ids(r.hits)).toEqual([old]);
    expect((await run(env, { query: '', from: Date.UTC(2026, 1, 18) }, null)).hits).toEqual([]);
    expect(ids((await run(env, { query: '', from: Date.UTC(2026, 1, 17) }, null)).hits)).toEqual([old]);
  });

  it('query_words_normalised', async () => {
    const env = setup();
    const ep = episode(env, 'atelier AI et IT pour les élèves');
    // Decomposed accents (NFD) still form one word.
    expect(ids((await run(env, { query: 'e\u0301le\u0300ves' }, null)).hits)).toEqual([ep]);
    // All-caps « AI » / « IT » are searched although « it » is a stop word.
    expect(ids((await run(env, { query: 'IT' }, null)).hits)).toEqual([ep]);
    expect((await run(env, { query: 'it' }, null)).hits).toEqual([]);
    // Many words: capped, never an error.
    expect((await run(env, { query: Array.from({ length: 200 }, (_, i) => `mot${i}`).join(' ') }, null)).hits).toEqual([]);
  });

  it('recall_latency_budget', async () => {
    const env = setup();
    const words = ['awa', 'devis', 'banque', 'garage', 'cotonou', 'marché', 'facture', 'réunion', 'projet', 'école', 'santé', 'voyage'];
    // Prepared inserts: createEpisode for 20 000 rows takes seconds the budget is not about.
    const ep = env.db.raw.prepare(
      `INSERT INTO episodes (id, ts, ended_at, source, title, content, importance, created_at)
       VALUES (?, ?, ?, 'conversation', 'Note', ?, 0.5, ?)`,
    );
    const doc = env.db.raw.prepare("INSERT INTO memory_docs (kind, ref_id, text, ts) VALUES ('episode', ?, ?, ?)");
    env.db.raw.transaction(() => {
      for (let i = 0; i < 20_000; i++) {
        const ts = NOW.getTime() - (i % 400) * DAY;
        const content = `${words[i % 12]} ${words[(i * 7) % 12]} note ${i}`;
        ep.run(`ep-${i}`, ts, ts + 1, content, ts);
        doc.run(`ep-${i}`, `Note\n${content}`, ts);
      }
    })();
    await embedAll(env);
    const times: number[] = [];
    for (let i = 0; i < 20; i++) {
      const t = performance.now();
      const r = await run(env, { query: `${words[i % 12]} ${words[(i + 3) % 12]}` });
      times.push(performance.now() - t);
      expect(r.hits).toHaveLength(10);
    }
    times.sort((a, b) => a - b);
    expect(times[18]!).toBeLessThan(300);
  }, 120_000);
});
