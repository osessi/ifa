import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { appendMessage, createConversation, recentHistory } from '../src/agent/conversation.js';
import { verifyAudit } from '../src/audit/log.js';
import { openDatabase, type Db } from '../src/db/open.js';
import {
  GRACE_MS,
  compactDecayed,
  forgetLater,
  forgetNow,
  nextPurgeAt,
  purgeDue,
  restoreForgotten,
  type ForgetCtx,
} from '../src/memory/forget.js';
import { recall } from '../src/memory/recall.js';
import { readMemorySettings } from '../src/memory/settings.js';
import { MemoryStore, SELF_ENTITY_ID } from '../src/memory/store.js';
import { VectorIndex } from '../src/memory/vectors.js';
import { HashEmbedder } from './fakes/hashEmbedder.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const MARK = 'quetzalbravo';
const DAY = 86_400_000;
const NOW = Date.UTC(2026, 9, 20, 12);
const CLEAN = { localOnly: false, tainted: false };
const DEFAULTS = readMemorySettings({ get: () => undefined });

interface Env {
  path: string;
  db: Db;
  store: MemoryStore;
  index: VectorIndex;
  embedder: HashEmbedder;
  clock: { t: number };
  ctx: ForgetCtx;
}

function setup(path = join(tmp(), 'ifa.db'), clock = { t: NOW }): Env {
  const db = openDatabase(path, KEY_A);
  const embedder = new HashEmbedder(64);
  const index = new VectorIndex(db);
  index.ensure({ id: embedder.modelId, dim: embedder.dim });
  const now = () => clock.t;
  return { path, db, store: new MemoryStore(db, now), index, embedder, clock, ctx: { db, index, now } };
}

async function embedAll({ db, index, embedder }: Env): Promise<void> {
  const docs = db.raw.prepare("SELECT id, text FROM memory_docs WHERE embed_state = 'pending'").all() as { id: number; text: string }[];
  const vs = await embedder.embed(
    docs.map((d) => d.text),
    'document',
  );
  const done = db.raw.prepare("UPDATE memory_docs SET embed_state = 'done' WHERE id = ?");
  db.raw.transaction(() => docs.forEach((d, i) => vs[i] && (index.upsert(d.id, vs[i]!), done.run(d.id))))();
}

/** An episode with its two conversation messages. */
function episode(env: Env, content: string, o: { ts?: number; importance?: number; pinned?: boolean; extraction?: 'pending' | 'skipped' } & Partial<typeof CLEAN> = {}) {
  const ts = o.ts ?? NOW - 3_600_000;
  const conv = createConversation(env.db, 'text', ts);
  const first = appendMessage(env.db, conv, { message: { role: 'user', content }, ts, ...CLEAN });
  const last = appendMessage(env.db, conv, { message: { role: 'assistant', content: 'Noté.' }, ts, ...CLEAN });
  const id = env.store.createEpisode({
    ts,
    endedAt: ts + 1000,
    source: 'conversation',
    conversationId: conv,
    messageRange: { first, last },
    title: content.slice(0, 80),
    content,
    importance: o.importance ?? 0.4,
    localOnly: o.localOnly ?? false,
    tainted: o.tainted ?? false,
    extraction: o.extraction ?? 'pending',
  });
  if (o.pinned) env.db.raw.prepare('UPDATE episodes SET pinned = 1 WHERE id = ?').run(id);
  return { id, conv };
}

function person(env: Env, name: string): string {
  return env.store.insertEntity({ name, kind: 'person', aliases: [], seenAt: NOW, ...CLEAN });
}

function fact(env: Env, episodeId: string, subject: string, statement: string, o: { object?: string; predicate?: string; exclusive?: boolean; validFrom?: number | null } = {}) {
  return env.store.addFact({
    subjectId: subject,
    predicate: o.predicate ?? 'likes',
    objectEntityId: o.object ?? null,
    objectValue: o.object ? null : statement,
    statement,
    level: 'semantic',
    exclusive: o.exclusive ?? false,
    validFrom: o.validFrom ?? null,
    validTo: null,
    confidence: 0.9,
    importance: 0.5,
    ...CLEAN,
    extractor: 'test',
    episodeId,
  }).id;
}

function daySummary(env: Env, dayStart: number, content: string, episodeIds: string[] = []): string {
  const id = `sum-${dayStart}`;
  env.db.raw
    .prepare(
      `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, created_at)
       VALUES (?, 'day', ?, ?, ?, '{}', ?)`,
    )
    .run(id, new Date(dayStart).toISOString().slice(0, 10), dayStart + DAY, content, dayStart + DAY);
  for (const e of episodeIds) env.db.raw.prepare('INSERT INTO summary_episodes (summary_id, episode_id) VALUES (?, ?)').run(id, e);
  env.store.indexDoc('summary', id, content, dayStart, CLEAN);
  return id;
}

/** Recall hits that carry `query` (vector search always returns the nearest documents, related or not). */
const search = async (env: Env, query: string) =>
  (await recall({ query }, { db: env.db, index: env.index, embedder: env.embedder, now: new Date(env.clock.t), timeZone: 'UTC' })).hits.filter(
    (h) => h.text.includes(query),
  );

/** Tables (rows and raw blobs) that still hold `needle`. */
function residue(db: Db, needle: string): string[] {
  const bytes = Buffer.from(needle);
  const tables = (db.raw.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").all() as { name: string }[])
    .map((r) => r.name)
    .filter((n) => n !== 'memory_fts' && n !== 'memory_vec' && !n.startsWith('sqlite_'));
  return tables.filter((t) =>
    (db.raw.prepare(`SELECT * FROM "${t}"`).raw().all() as unknown[][]).some((row) =>
      row.some((c) => (typeof c === 'string' && c.includes(needle)) || (Buffer.isBuffer(c) && c.includes(bytes))),
    ),
  );
}

function vecBytesPresent(db: Db, v: Float32Array): boolean {
  const needle = Buffer.from(v.buffer, v.byteOffset, 16);
  const shadows = (db.raw.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'memory\\_vec\\_%' ESCAPE '\\'").all() as { name: string }[]).map((r) => r.name);
  return shadows.some((t) =>
    (db.raw.prepare(`SELECT * FROM "${t}"`).raw().all() as unknown[][]).some((row) => row.some((c) => Buffer.isBuffer(c) && c.includes(needle))),
  );
}

const count = (db: Db, sql: string, ...args: unknown[]) => (db.raw.prepare(sql).get(...args) as { n: number }).n;

describe('forgetting', () => {
  it('forget_episode_no_residue', async () => {
    const env = setup();
    const self = env.store.ensureSelf();
    const { id: ep, conv } = episode(env, `Mon code secret est ${MARK}`);
    const f = fact(env, ep, self, `Le mot ${MARK} compte pour moi`);
    const sum = daySummary(env, NOW - (NOW % DAY), `Journée : ${MARK}`, [ep]);
    await embedAll(env);
    const epDoc = (env.db.raw.prepare("SELECT id, text FROM memory_docs WHERE kind = 'episode' AND ref_id = ?").get(ep) as { id: number; text: string });
    const [v] = await env.embedder.embed([epDoc.text], 'document');
    expect(vecBytesPresent(env.db, v!)).toBe(true);
    expect(residue(env.db, MARK).length).toBeGreaterThan(0);
    expect((await search(env, MARK)).length).toBeGreaterThan(0);

    const report = forgetNow(env.ctx, [{ kind: 'episode', id: ep }], 'user');

    expect(residue(env.db, MARK)).toEqual([]);
    expect(vecBytesPresent(env.db, v!)).toBe(false);
    expect(await search(env, MARK)).toEqual([]);
    expect(env.store.getFact(f)).toBeNull();
    expect(count(env.db, 'SELECT count(*) AS n FROM conversations WHERE id = ?', conv)).toBe(0);
    expect(env.db.raw.prepare('SELECT content, stale FROM summaries WHERE id = ?').get(sum)).toEqual({ content: '', stale: 1 });
    expect(report).toMatchObject({ episodes: 1, facts: 1, messages: 2, summaries: 1 });
    expect(report.documents).toBeGreaterThanOrEqual(3);
    expect(report.vectors).toBeGreaterThanOrEqual(3);
  });

  it('shared_fact_survives', () => {
    const env = setup();
    const self = env.store.ensureSelf();
    const { id: a } = episode(env, 'premier', { tainted: true, localOnly: true });
    const { id: b } = episode(env, 'second');
    const f = fact(env, a, self, 'Aime le thé');
    expect(fact(env, b, self, 'Aime le thé')).toBe(f);
    expect(env.store.getFact(f)).toMatchObject({ tainted: true, localOnly: true });
    forgetNow(env.ctx, [{ kind: 'episode', id: a }], 'user');
    expect(env.store.getFact(f)).toMatchObject({ tainted: false, localOnly: false, status: 'active' });
    expect(env.db.raw.prepare('SELECT episode_id AS e FROM fact_sources WHERE fact_id = ?').all(f)).toEqual([{ e: b }]);
    expect(env.db.raw.prepare("SELECT tainted, local_only AS l FROM memory_docs WHERE kind = 'fact' AND ref_id = ?").get(f)).toEqual({ tainted: 0, l: 0 });
  });

  it('orphan_entity_removed_self_kept', () => {
    const env = setup();
    const self = env.store.ensureSelf();
    const { id: ep } = episode(env, 'Déjeuner avec Kossi');
    const { id: other } = episode(env, 'Appel avec Awa');
    const kossi = person(env, 'Kossi');
    const awa = person(env, 'Awa');
    env.store.addMentions(ep, [self, kossi, awa], NOW);
    env.store.addMentions(other, [self, awa], NOW);
    forgetNow(env.ctx, [{ kind: 'episode', id: ep }], 'user');
    expect(env.store.getEntity(kossi)).toBeNull();
    expect(env.store.getEntity(self)).not.toBeNull();
    expect(env.store.getEntity(awa)).toMatchObject({ mentionCount: 1 });
    // The co-mention of the forgotten episode is gone; the one of the kept episode stays.
    expect(env.db.raw.prepare('SELECT weight FROM edges').all()).toEqual([{ weight: 1 }]);
    expect(count(env.db, "SELECT count(*) AS n FROM memory_docs WHERE kind = 'entity' AND ref_id = ?", kossi)).toBe(0);
  });

  it('forgetting_newer_fact_reactivates_older', () => {
    const env = setup();
    const self = env.store.ensureSelf();
    const { id: e1 } = episode(env, 'Je vis à Cotonou', { ts: NOW - 10 * DAY });
    const { id: e2 } = episode(env, 'Je vis à Lomé', { ts: NOW - DAY });
    const old = fact(env, e1, self, 'Vit à Cotonou', { predicate: 'lives_in', exclusive: true });
    const newer = fact(env, e2, self, 'Vit à Lomé', { predicate: 'lives_in', exclusive: true });
    expect(env.store.getFact(old)).toMatchObject({ status: 'superseded', supersededBy: newer });
    forgetNow(env.ctx, [{ kind: 'fact', id: newer }], 'user');
    expect(env.store.getFact(old)).toMatchObject({ status: 'active', supersededBy: null, validTo: null });
    // The fact's episode is kept and never re-extracted.
    expect(env.store.getEpisode(e2)).toMatchObject({ extraction: 'done' });
  });

  it('forget_entity_keeps_episodes', () => {
    const env = setup();
    const self = env.store.ensureSelf();
    const { id: ep } = episode(env, 'Kossi est mon frère');
    const kossi = person(env, 'Kossi');
    env.store.addMentions(ep, [self, kossi], NOW);
    const f = fact(env, ep, self, 'Kossi est mon frère', { predicate: 'sibling', object: kossi });
    const r = forgetNow(env.ctx, [{ kind: 'entity', id: kossi }], 'user');
    expect(r).toMatchObject({ entities: 1, facts: 1, episodes: 0 });
    expect(env.store.getEntity(kossi)).toBeNull();
    expect(env.store.getFact(f)).toBeNull();
    expect(env.store.getEpisode(ep)).not.toBeNull();
    expect(count(env.db, 'SELECT count(*) AS n FROM edges')).toBe(0);
    // Self is never forgotten, even when asked.
    forgetNow(env.ctx, [{ kind: 'entity', id: SELF_ENTITY_ID }], 'user');
    expect(env.store.getEntity(SELF_ENTITY_ID)).not.toBeNull();
  });

  it('summary_marked_stale', () => {
    const env = setup();
    const day = NOW - (NOW % DAY);
    const { id: ep } = episode(env, 'Visite au marché');
    // Not linked, but its period holds the episode.
    const sum = daySummary(env, day, 'Journée au marché');
    const other = daySummary(env, day - 3 * DAY, 'Autre jour');
    forgetNow(env.ctx, [{ kind: 'episode', id: ep }], 'user');
    expect(env.db.raw.prepare('SELECT content, stale, suppressed FROM summaries WHERE id = ?').get(sum)).toEqual({ content: '', stale: 1, suppressed: 0 });
    expect(env.db.raw.prepare('SELECT content, stale FROM summaries WHERE id = ?').get(other)).toEqual({ content: 'Autre jour', stale: 0 });
    // A summary forgotten on purpose is suppressed, never regenerated.
    forgetNow(env.ctx, [{ kind: 'summary', id: other }], 'user');
    expect(env.db.raw.prepare('SELECT content, stale, suppressed FROM summaries WHERE id = ?').get(other)).toEqual({ content: '', stale: 0, suppressed: 1 });
  });

  it('grace_hides_then_purges', async () => {
    const env = setup();
    const self = env.store.ensureSelf();
    const { id: ep } = episode(env, `Note ${MARK}`);
    const f = fact(env, ep, self, `Aime ${MARK}`);
    await embedAll(env);
    const vectors = env.index.count();
    const { token, report } = forgetLater(env.ctx, [{ kind: 'episode', id: ep }], 'agent');
    expect(token).toMatch(/^[0-9a-f]{16}$/);
    expect(report).toMatchObject({ episodes: 1, facts: 1, documents: 2, vectors: 2 });
    expect(await search(env, MARK)).toEqual([]);
    expect(env.index.count()).toBe(vectors - 2);
    expect(nextPurgeAt(env.db)).toBe(NOW + GRACE_MS);

    expect(restoreForgotten(env.ctx, token)).toBe(true);
    expect(restoreForgotten(env.ctx, token)).toBe(false);
    expect(env.store.getEpisode(ep)!.forgetAt).toBeNull();
    expect(env.store.getFact(f)!.forgetAt).toBeNull();
    expect(nextPurgeAt(env.db)).toBeNull();
    expect(count(env.db, "SELECT count(*) AS n FROM memory_docs WHERE embed_state = 'pending'")).toBe(2);
    await embedAll(env);
    expect((await search(env, MARK)).map((h) => h.id).sort()).toEqual([ep, f].sort());

    forgetLater(env.ctx, [{ kind: 'episode', id: ep }], 'agent');
    env.clock.t += GRACE_MS - 1;
    expect(purgeDue(env.ctx).episodes).toBe(0);
    env.clock.t += 1;
    expect(purgeDue(env.ctx)).toMatchObject({ episodes: 1, facts: 1, messages: 2 });
    expect(residue(env.db, MARK)).toEqual([]);
    expect(nextPurgeAt(env.db)).toBeNull();
  });

  it('pending_forget_leaves_history_at_once', () => {
    const env = setup();
    const { id: ep, conv } = episode(env, `Note ${MARK}`);
    appendMessage(env.db, conv, { message: { role: 'user', content: 'autre chose' }, ts: NOW - 1000, ...CLEAN });
    expect(recentHistory(env.db, conv, NOW)!.map((m) => m.message.content)).toHaveLength(3);
    const { token } = forgetLater(env.ctx, [{ kind: 'episode', id: ep }], 'agent');
    expect(recentHistory(env.db, conv, NOW)!.map((m) => m.message.content)).toEqual(['autre chose']);
    restoreForgotten(env.ctx, token);
    expect(recentHistory(env.db, conv, NOW)).toHaveLength(3);
  });

  it('grace_hides_summaries_then_purge_empties_them', async () => {
    const env = setup();
    const day = NOW - (NOW % DAY);
    const { id: ep } = episode(env, `Note ${MARK}`);
    const sum = daySummary(env, day, `Journée ${MARK}`, [ep]);
    const docText = () => env.db.raw.prepare("SELECT text, ts FROM memory_docs WHERE kind = 'summary' AND ref_id = ?").get(sum);
    const before = docText();
    const { token } = forgetLater(env.ctx, [{ kind: 'episode', id: ep }], 'agent');
    expect(docText()).toBeUndefined();
    expect(await search(env, MARK)).toEqual([]);
    expect(restoreForgotten(env.ctx, token)).toBe(true);
    expect(docText()).toEqual(before);
    forgetLater(env.ctx, [{ kind: 'episode', id: ep }], 'agent');
    env.clock.t += GRACE_MS;
    purgeDue(env.ctx);
    expect(env.db.raw.prepare('SELECT content, stale FROM summaries WHERE id = ?').get(sum)).toEqual({ content: '', stale: 1 });
    const audit = env.db.raw.prepare("SELECT actor FROM audit_log WHERE action = 'memory.forget' ORDER BY id DESC LIMIT 1").get();
    expect(audit).toEqual({ actor: 'system' });
  });

  it('restore_never_overwrites_a_rewritten_summary', () => {
    const env = setup();
    const day = NOW - (NOW % DAY);
    const { id: ep } = episode(env, `Note ${MARK}`);
    const sum = daySummary(env, day, `Journée ${MARK}`, [ep]);
    const { token } = forgetLater(env.ctx, [{ kind: 'episode', id: ep }], 'agent');
    // Rewritten during the grace period (without the hidden episode).
    env.db.raw.prepare("UPDATE summaries SET content = 'Journée réécrite', created_at = created_at + 1 WHERE id = ?").run(sum);
    env.store.indexDoc('summary', sum, 'Journée réécrite', day, CLEAN);
    expect(restoreForgotten(env.ctx, token)).toBe(true);
    expect(env.db.raw.prepare("SELECT text FROM memory_docs WHERE kind = 'summary' AND ref_id = ?").get(sum)).toEqual({ text: 'Journée réécrite' });
    // Written again later, with the restored episode.
    expect(env.db.raw.prepare('SELECT stale FROM summaries WHERE id = ?').get(sum)).toEqual({ stale: 1 });
  });

  it('grace_refuses_summary_and_activity', () => {
    const env = setup();
    const sum = daySummary(env, NOW - (NOW % DAY), 'Journée');
    expect(() => forgetLater(env.ctx, [{ kind: 'summary', id: sum }], 'agent')).toThrow();
    expect(() => forgetLater(env.ctx, [{ kind: 'activity', from: NOW - 1000, to: NOW }], 'agent')).toThrow();
    expect(env.db.raw.prepare('SELECT content FROM summaries WHERE id = ?').get(sum)).toEqual({ content: 'Journée' });
  });

  it('losing_trusted_source_resettles', () => {
    const env = setup();
    const self = env.store.ensureSelf();
    const { id: e1 } = episode(env, 'Je vis à Cotonou', { ts: NOW - 10 * DAY });
    const { id: e2 } = episode(env, 'Je vis à Lomé', { ts: NOW - 2 * DAY });
    const { id: e3 } = episode(env, 'Page web : il vit à Lomé', { ts: NOW - DAY, tainted: true });
    const f1 = fact(env, e1, self, 'Vit à Cotonou', { predicate: 'lives_in', exclusive: true });
    const f2 = fact(env, e2, self, 'Vit à Lomé', { predicate: 'lives_in', exclusive: true });
    expect(fact(env, e3, self, 'Vit à Lomé', { predicate: 'lives_in', exclusive: true })).toBe(f2);
    expect(env.store.getFact(f1)).toMatchObject({ status: 'superseded', supersededBy: f2 });
    // Only the untrusted page still says Lomé: the trusted Cotonou fact is current again.
    forgetNow(env.ctx, [{ kind: 'episode', id: e2 }], 'user');
    expect(env.store.getFact(f1)).toMatchObject({ status: 'active' });
    expect(env.store.getFact(f2)).toMatchObject({ tainted: true });
  });

  it('entity_forget_resurrects_nothing', () => {
    const env = setup();
    const self = env.store.ensureSelf();
    const awa = person(env, 'Awa');
    const kossi = person(env, 'Kossi');
    const { id: e1 } = episode(env, 'Je vis avec Awa', { ts: NOW - 10 * DAY });
    const { id: e2 } = episode(env, 'Je vis avec Kossi', { ts: NOW - DAY });
    const old = fact(env, e1, self, 'Vit avec Awa', { predicate: 'lives_with', exclusive: true, object: awa });
    fact(env, e2, self, 'Vit avec Kossi', { predicate: 'lives_with', exclusive: true, object: kossi });
    forgetNow(env.ctx, [{ kind: 'entity', id: kossi }], 'user');
    expect(env.store.getFact(old)).toMatchObject({ status: 'superseded' });
  });

  it('delayed_entity_forget_resurrects_nothing', () => {
    const env = setup();
    const self = env.store.ensureSelf();
    const awa = person(env, 'Awa');
    const kossi = person(env, 'Kossi');
    const { id: e1 } = episode(env, 'Je vis avec Awa', { ts: NOW - 10 * DAY });
    const { id: e2 } = episode(env, 'Je vis avec Kossi', { ts: NOW - DAY });
    const old = fact(env, e1, self, 'Vit avec Awa', { predicate: 'lives_with', exclusive: true, object: awa });
    const newer = fact(env, e2, self, 'Vit avec Kossi', { predicate: 'lives_with', exclusive: true, object: kossi });
    forgetLater(env.ctx, [{ kind: 'entity', id: kossi }], 'agent');
    env.clock.t += GRACE_MS;
    expect(purgeDue(env.ctx)).toMatchObject({ entities: 1, facts: 1 });
    expect(env.store.getFact(newer)).toBeNull();
    expect(env.store.getFact(old)).toMatchObject({ status: 'superseded' });
  });

  it('restore_refused_after_grace', () => {
    const env = setup();
    const { id: ep } = episode(env, 'Note');
    const { token } = forgetLater(env.ctx, [{ kind: 'episode', id: ep }], 'agent');
    env.clock.t += GRACE_MS;
    expect(restoreForgotten(env.ctx, token)).toBe(false);
    expect(env.store.getEpisode(ep)!.forgetAt).toBe(NOW + GRACE_MS);
  });

  it('purge_survives_restart', () => {
    const env = setup();
    const { id: ep } = episode(env, `Note ${MARK}`);
    forgetLater(env.ctx, [{ kind: 'episode', id: ep }], 'agent');
    env.db.close();
    const again = setup(env.path, { t: NOW + 11 * 60_000 });
    expect(purgeDue(again.ctx).episodes).toBe(1);
    expect(residue(again.db, MARK)).toEqual([]);
    again.db.close();
  });

  it('audit_without_content', () => {
    const env = setup();
    const { id: ep } = episode(env, `Note ${MARK}`);
    forgetNow(env.ctx, [{ kind: 'episode', id: ep }], 'decay');
    const row = env.db.raw.prepare("SELECT actor, payload_json AS p FROM audit_log WHERE action = 'memory.forget'").get() as { actor: string; p: string };
    expect(row.actor).toBe('system');
    expect(row.p).not.toContain(MARK);
    expect(JSON.parse(row.p)).toMatchObject({ by: 'decay', targets: [{ kind: 'episode', id: ep }], more: 0, report: { episodes: 1 } });
    expect(verifyAudit(env.db).ok).toBe(true);
  });

  it('compaction_off_by_default', () => {
    const env = setup();
    const { id: ep } = episode(env, 'Très vieux souvenir', { ts: NOW - 5 * 365 * DAY, importance: 0.01, extraction: 'skipped' });
    daySummary(env, NOW - 5 * 365 * DAY - ((NOW - 5 * 365 * DAY) % DAY), 'Ce jour-là', [ep]);
    expect(DEFAULTS.compactAfterDays).toBeNull();
    expect(compactDecayed(env.ctx, DEFAULTS)).toBe(0);
    expect(env.store.getEpisode(ep)).toMatchObject({ content: 'Très vieux souvenir', compactedAt: null });
    expect(count(env.db, "SELECT count(*) AS n FROM audit_log WHERE action = 'memory.compact'")).toBe(0);
  });

  it('compaction_rules', () => {
    const env = setup();
    const old = NOW - 400 * DAY;
    const covered = (ts: number, o: Parameters<typeof episode>[2] = {}) => {
      const e = episode(env, 'Vieux détail', { ts, importance: 0.01, extraction: 'skipped', ...o });
      daySummary(env, ts - (ts % DAY), 'Résumé', [e.id]);
      return e.id;
    };
    const target = covered(old);
    const pinned = covered(old - DAY, { pinned: true });
    const recent = covered(NOW - 10 * DAY);
    const bare = episode(env, 'Vieux détail', { ts: old, importance: 0.01, extraction: 'skipped' }).id;
    expect(compactDecayed(env.ctx, { ...DEFAULTS, compactAfterDays: 180 })).toBe(1);
    expect(env.store.getEpisode(target)).toMatchObject({ content: '', compactedAt: NOW });
    expect(env.db.raw.prepare("SELECT text FROM memory_docs WHERE kind = 'episode' AND ref_id = ?").get(target)).toEqual({ text: 'Vieux détail' });
    expect(count(env.db, 'SELECT count(*) AS n FROM messages WHERE conversation_id = (SELECT conversation_id FROM episodes WHERE id = ?)', target)).toBe(0);
    for (const id of [pinned, recent, bare]) expect(env.store.getEpisode(id)).toMatchObject({ content: 'Vieux détail', compactedAt: null });
    expect(count(env.db, "SELECT count(*) AS n FROM audit_log WHERE action = 'memory.compact'")).toBe(1);
  });

  it('activity_range_forget', () => {
    const env = setup();
    const ins = env.db.raw.prepare("INSERT INTO activity (app, bundle_id, title, started_at, ended_at) VALUES ('Notes', 'com.apple.Notes', NULL, ?, ?)");
    ins.run(NOW - 5 * 3_600_000, NOW - 4 * 3_600_000); // before
    ins.run(NOW - 2 * 3_600_000, NOW - 3_600_000 + 60_000); // overlaps the start
    ins.run(NOW - 30 * 60_000, NOW - 20 * 60_000); // inside
    ins.run(NOW + 3_600_000, NOW + 2 * 3_600_000); // after
    const r = forgetNow(env.ctx, [{ kind: 'activity', from: NOW - 3_600_000, to: NOW }], 'user');
    expect(r.activity).toBe(2);
    expect(count(env.db, 'SELECT count(*) AS n FROM activity')).toBe(2);
  });
});
