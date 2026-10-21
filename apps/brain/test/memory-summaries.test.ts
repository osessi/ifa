import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import { readFileSync } from 'node:fs';
import { exportMemory } from '../src/memory/export.js';
import { expireActivity, forgetLater, forgetNow, purgeDue, restoreForgotten, GRACE_MS, type ForgetCtx } from '../src/memory/forget.js';
import type { MemoryModelEnv } from '../src/memory/models.js';
import { readMemorySettings } from '../src/memory/settings.js';
import { applyLocalOnlyPolicy } from '../src/memory/recall.js';
import { MemoryStore } from '../src/memory/store.js';
import { setSetting } from '../src/settings/store.js';
import {
  condense,
  dayKey,
  generateDaily,
  generateWeekly,
  missingPeriods,
  nextSummaryAt,
  weekStartKey,
  type SummaryDeps,
} from '../src/memory/summaries.js';
import { FakeModel, say } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const DAY = 86_400_000;
/** Tuesday 20 October 2026, noon UTC. */
const NOW = Date.UTC(2026, 9, 20, 12);
const ON_19 = Date.UTC(2026, 9, 19, 10);

interface Env {
  db: Db;
  store: MemoryStore;
  deps: (e: { online?: FakeModel | null; offline?: FakeModel | null }) => SummaryDeps;
}

function setup(): Env {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  const store = new MemoryStore(db, () => NOW);
  const deps = (e: { online?: FakeModel | null; offline?: FakeModel | null }): SummaryDeps => {
    const env: MemoryModelEnv = { mode: 'auto', offline: () => e.offline ?? null, online: async () => e.online ?? null };
    return { db, store, env, signal: new AbortController().signal, now: () => NOW, timeZone: 'UTC' };
  };
  return { db, store, deps };
}

const cloud = (...texts: string[]) => new FakeModel(texts.map(say), { modelId: 'cloud-x' });
const local = (...texts: string[]) => new FakeModel(texts.map(say), { kind: 'local', modelId: 'local-y' });

function episode(env: Env, content: string, o: { ts?: number; localOnly?: boolean; tainted?: boolean; importance?: number; pinned?: boolean } = {}): string {
  const ts = o.ts ?? ON_19;
  const id = env.store.createEpisode({
    ts,
    endedAt: ts + 1000,
    source: 'conversation',
    title: content.slice(0, 40),
    content,
    importance: o.importance ?? 0.4,
    localOnly: o.localOnly ?? false,
    tainted: o.tainted ?? false,
    extraction: 'skipped',
  });
  if (o.pinned) env.db.raw.prepare('UPDATE episodes SET pinned = 1 WHERE id = ?').run(id);
  return id;
}

function summaryRow(
  env: Env,
  period: 'day' | 'week',
  start: string,
  content: string,
  o: { stale?: boolean; suppressed?: boolean; createdAt?: number; model?: string | null } = {},
): string {
  const id = `${period}-${start}`;
  const t = Date.parse(`${start}T00:00:00Z`);
  env.db.raw
    .prepare(
      `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, model, stale, suppressed, created_at)
       VALUES (?, ?, ?, ?, ?, '{}', ?, ?, ?, ?)`,
    )
    .run(id, period, start, t + (period === 'day' ? DAY : 7 * DAY), content, o.model === undefined ? 'online:cloud-x' : o.model, +!!o.stale, +!!o.suppressed, o.createdAt ?? t);
  return id;
}

function fact(env: Env, episodeId: string, statement: string, subjectId?: string): string {
  const subject = subjectId ?? env.store.insertEntity({ name: 'Sujet', kind: 'person', aliases: [], seenAt: NOW, localOnly: false, tainted: false });
  return env.store.addFact({
    subjectId: subject,
    predicate: 'likes',
    objectEntityId: null,
    objectValue: statement,
    statement,
    level: 'semantic',
    exclusive: false,
    validFrom: null,
    validTo: null,
    confidence: 0.9,
    importance: 0.5,
    localOnly: false,
    tainted: false,
    extractor: 'test',
    episodeId,
  }).id;
}

const ctxOf = (env: Env, now = () => NOW): ForgetCtx => ({ db: env.db, index: null, now });
const summaryCount = (env: Env) =>
  env.db.raw.prepare("SELECT (SELECT count(*) FROM summaries WHERE content != '') AS rows, (SELECT count(*) FROM memory_docs WHERE kind = 'summary') AS docs").get();

const activity = (env: Env, app: string, from: number, to: number) =>
  env.db.raw
    .prepare('INSERT INTO activity (app, bundle_id, title, started_at, ended_at) VALUES (?, ?, NULL, ?, ?)')
    .run(app, `com.exemple.${app.toLowerCase()}`, from, to);

const userText = (m: FakeModel, i = 0) => m.requests[i]!.messages.map((x) => ('content' in x ? String(x.content) : '')).join('\n');

describe('summaries', () => {
  it('day_and_week_keys', () => {
    expect(dayKey(Date.UTC(2026, 9, 19, 23, 30), 'Europe/Paris')).toBe('2026-10-20');
    expect(weekStartKey(Date.UTC(2026, 9, 25, 12), 'UTC')).toBe('2026-10-19');
    expect(weekStartKey(Date.UTC(2026, 9, 19, 12), 'UTC')).toBe('2026-10-19');
  });

  it('daily_summary_created_and_indexed', async () => {
    const env = setup();
    const eps = [episode(env, 'Réunion avec Awa'), episode(env, 'Déjeuner au marché'), episode(env, 'Appel de Kossi')];
    const model = cloud('Journée chargée : réunion avec Awa, déjeuner, appel de Kossi.');
    expect(await generateDaily('2026-10-19', env.deps({ online: model }))).toBe('created');
    const row = env.db.raw.prepare("SELECT id, period_start AS s, period_end AS e, local_only AS l, tainted, stale FROM summaries WHERE period = 'day'").get() as Record<string, unknown>;
    expect(row).toMatchObject({ s: '2026-10-19', e: Date.UTC(2026, 9, 20), l: 0, tainted: 0, stale: 0 });
    const links = env.db.raw.prepare('SELECT episode_id AS e FROM summary_episodes WHERE summary_id = ?').all(row.id) as { e: string }[];
    expect(links.map((l) => l.e).sort()).toEqual([...eps].sort());
    const hit = env.db.raw
      .prepare("SELECT d.kind, d.ts FROM memory_fts f JOIN memory_docs d ON d.id = f.rowid WHERE memory_fts MATCH 'chargee' ")
      .all();
    expect(hit).toEqual([{ kind: 'summary', ts: Date.UTC(2026, 9, 19) }]);
    // Episodes reach the model as data.
    expect((userText(model).match(/<ifa:donnees-externes/g) ?? []).length).toBeGreaterThanOrEqual(3);
  });

  it('local_only_input_stays_local', async () => {
    const env = setup();
    episode(env, 'Message WhatsApp de Awa', { localOnly: true });
    episode(env, 'Note ordinaire');
    const online = cloud('x');
    expect(await generateDaily('2026-10-19', env.deps({ online }))).toBe('waiting_local');
    expect(online.calls).toBe(0);
    expect(await generateDaily('2026-10-19', env.deps({ online, offline: local('Résumé local.') }))).toBe('created');
    expect(online.calls).toBe(0);
    expect(env.db.raw.prepare('SELECT local_only AS l FROM summaries').get()).toEqual({ l: 1 });
  });

  it('section_flags_fold_into_the_summary', async () => {
    const env = setup();
    const section = { text: 'Tâche : payer le loyer', localOnly: true, tainted: true };
    const deps = (e: { online?: FakeModel; offline?: FakeModel }) => ({ ...env.deps(e), sections: [(day: string) => (day === '2026-10-19' ? section : null)] });
    const online = cloud('x');
    // A local-only section alone: never sent online.
    expect(await generateDaily('2026-10-19', deps({ online }))).toBe('waiting_local');
    expect(online.calls).toBe(0);
    const offline = local('Loyer à payer.');
    expect(await generateDaily('2026-10-19', deps({ online, offline }))).toBe('created');
    expect(userText(offline)).toContain('payer le loyer');
    expect(env.db.raw.prepare('SELECT local_only AS l, tainted AS t FROM summaries').get()).toEqual({ l: 1, t: 1 });
  });

  it('activity_is_stats_not_input', async () => {
    const env = setup();
    episode(env, 'Travail sur la maquette');
    activity(env, 'Figma', ON_19, ON_19 + 3_600_000);
    const model = cloud('Journée de travail.');
    expect(await generateDaily('2026-10-19', env.deps({ online: model }))).toBe('created');
    expect(userText(model)).not.toContain('Figma');
    const row = env.db.raw.prepare('SELECT stats_json AS s, local_only AS l FROM summaries').get() as { s: string; l: number };
    expect(JSON.parse(row.s).activity).toEqual([{ app: 'Figma', bundleId: 'com.exemple.figma', minutes: 60 }]);
    expect(row.l).toBe(0);

    // Activity only: numbers, no model.
    activity(env, 'Notes', Date.UTC(2026, 9, 18, 9), Date.UTC(2026, 9, 18, 10));
    const none = cloud();
    expect(await generateDaily('2026-10-18', env.deps({ online: none }))).toBe('created');
    expect(none.calls).toBe(0);
    const only = env.db.raw.prepare("SELECT content, stats_json AS s FROM summaries WHERE period_start = '2026-10-18'").get() as { content: string; s: string };
    expect(only.content).not.toContain('Notes');
    expect(JSON.parse(only.s).activity[0].app).toBe('Notes');
  });

  it('empty_day_writes_nothing', async () => {
    const env = setup();
    expect(await generateDaily('2026-10-19', env.deps({ online: cloud() }))).toBe('empty');
    expect(env.db.raw.prepare('SELECT count(*) AS n FROM summaries').get()).toEqual({ n: 0 });
  });

  it('tainted_input_taints_summary_and_secrets_stay_home', async () => {
    const env = setup();
    const key = 'sk-ant-' + 'k'.repeat(30);
    episode(env, `Page web lue : la clé est ${key}`, { tainted: true });
    const model = cloud('Lecture d’une page web.');
    expect(await generateDaily('2026-10-19', env.deps({ online: model }))).toBe('created');
    expect(userText(model)).not.toContain(key);
    expect(env.db.raw.prepare('SELECT tainted FROM summaries').get()).toEqual({ tainted: 1 });
  });

  it('day_with_pending_forget_waits', async () => {
    const env = setup();
    const ep = episode(env, 'À oublier');
    env.db.raw.prepare('UPDATE episodes SET forget_at = ? WHERE id = ?').run(NOW + 60_000, ep);
    const model = cloud('x');
    expect(await generateDaily('2026-10-19', env.deps({ online: model }))).toBe('retry');
    expect(model.calls).toBe(0);
  });

  it('suppressed_summary_never_rewritten', async () => {
    const env = setup();
    episode(env, 'Note');
    summaryRow(env, 'day', '2026-10-19', '', { suppressed: true });
    const model = cloud('x');
    expect(await generateDaily('2026-10-19', env.deps({ online: model }))).toBe('empty');
    expect(model.calls).toBe(0);
  });

  it('missing_periods_catch_up', () => {
    const env = setup();
    // Computer off on the 17th, 18th and 19th: nothing was summarised.
    for (const d of [17, 18, 19]) episode(env, `Jour ${d}`, { ts: Date.UTC(2026, 9, d, 10) });
    episode(env, 'Jour 16', { ts: Date.UTC(2026, 9, 16, 10) });
    summaryRow(env, 'day', '2026-10-16', '', { suppressed: true });
    episode(env, 'Jour 15', { ts: Date.UTC(2026, 9, 15, 10) });
    summaryRow(env, 'day', '2026-10-15', '', { stale: true });
    episode(env, 'Jour 14', { ts: Date.UTC(2026, 9, 14, 10) });
    summaryRow(env, 'day', '2026-10-14', 'Déjà résumé', { createdAt: NOW + 1 });
    // Today (the 20th) is not over and 21:30 has not passed.
    episode(env, 'Aujourd’hui', { ts: NOW - 1000 });
    const m = missingPeriods(env.db, NOW, 'UTC');
    expect(m.days).toEqual(['2026-10-15', '2026-10-17', '2026-10-18', '2026-10-19']);
    expect(m.weeks).toEqual(['2026-10-12']);
    // After 21:30, today is due too.
    expect(missingPeriods(env.db, Date.UTC(2026, 9, 20, 21, 31), 'UTC').days).toContain('2026-10-20');
  });

  it('weekly_from_dailies', async () => {
    const env = setup();
    const days = Array.from({ length: 7 }, (_, i) => `2026-10-${String(12 + i).padStart(2, '0')}`);
    for (const [i, d] of days.entries()) summaryRow(env, 'day', d, `texte-du-jour-${i}`);
    const model = cloud('Semaine productive.');
    expect(await generateWeekly('2026-10-12', env.deps({ online: model }))).toBe('created');
    const text = userText(model);
    for (let i = 0; i < 7; i++) expect(text).toContain(`texte-du-jour-${i}`);
    expect((text.match(/<ifa:donnees-externes/g) ?? []).length).toBeGreaterThanOrEqual(7);
    expect(env.db.raw.prepare("SELECT period_end AS e, content FROM summaries WHERE period = 'week'").get()).toEqual({
      e: Date.UTC(2026, 9, 19),
      content: 'Semaine productive.',
    });
  });

  // Forgotten during the model call: the summary is never written.
  const TODAY = '2026-10-20';
  for (const what of ['episode', 'fact', 'entity'] as const) {
    it(`daily_forget_${what}_mid_call_retries`, async () => {
      const env = setup();
      const ep = episode(env, 'Dîner avec Awa', { ts: NOW - 1000 });
      const awa = env.store.insertEntity({ name: 'Awa', kind: 'person', aliases: [], seenAt: NOW, localOnly: false, tainted: false });
      const f = fact(env, ep, 'Awa aime le thé', awa);
      const target = what === 'episode' ? ep : what === 'fact' ? f : awa;
      const model = new FakeModel([
        () => {
          forgetNow(ctxOf(env), [{ kind: what, id: target }], 'user');
          return say('Dîner avec Awa, qui aime le thé.');
        },
      ]);
      expect(await generateDaily(TODAY, env.deps({ online: model }))).toBe('retry');
      expect(summaryCount(env)).toEqual({ rows: 0, docs: 0 });
    });

    it(`weekly_forget_${what}_mid_call_retries`, async () => {
      const env = setup();
      const ep = episode(env, 'Dîner avec Awa', { ts: NOW - 1000 });
      const awa = env.store.insertEntity({ name: 'Awa', kind: 'person', aliases: [], seenAt: NOW, localOnly: false, tainted: false });
      const f = fact(env, ep, 'Awa aime le thé', awa);
      expect(await generateDaily(TODAY, env.deps({ online: cloud('Dîner avec Awa, qui aime le thé.') }))).toBe('created');
      const target = what === 'episode' ? ep : what === 'fact' ? f : awa;
      const model = new FakeModel([
        () => {
          forgetNow(ctxOf(env), [{ kind: what, id: target }], 'user');
          return say('Semaine : Awa aime le thé.');
        },
      ]);
      expect(await generateWeekly('2026-10-19', env.deps({ online: model }))).toBe('retry');
      expect(env.db.raw.prepare("SELECT count(*) AS n FROM summaries WHERE period = 'week'").get()).toEqual({ n: 0 });
      expect(env.db.raw.prepare("SELECT count(*) AS n FROM memory_fts WHERE memory_fts MATCH 'the'").get()).toEqual({ n: 0 });
    });
  }

  it('late_content_makes_period_due_again', () => {
    const env = setup();
    // Summarised before an episode (created at NOW) arrived the same day.
    episode(env, 'Tard le soir', { ts: Date.UTC(2026, 9, 13, 22) });
    summaryRow(env, 'day', '2026-10-13', 'Journée', { createdAt: NOW - 1 });
    // A week summarised before one of its dailies was written again.
    summaryRow(env, 'week', '2026-10-05', 'Semaine', { createdAt: NOW - 10 });
    summaryRow(env, 'day', '2026-10-06', 'Jour réécrit', { createdAt: NOW - 5 });
    const m = missingPeriods(env.db, NOW, 'UTC');
    expect(m.days).toContain('2026-10-13');
    expect(m.weeks).toContain('2026-10-05');
    // Written after everything: nothing to do.
    env.db.raw.prepare("UPDATE summaries SET created_at = ? WHERE id IN ('day-2026-10-13', 'week-2026-10-05')").run(NOW + 1);
    const again = missingPeriods(env.db, NOW, 'UTC');
    expect(again.days).not.toContain('2026-10-13');
    expect(again.weeks).not.toContain('2026-10-05');
  });

  it('weekly_skips_activity_only_dailies', async () => {
    const env = setup();
    summaryRow(env, 'day', '2026-10-12', 'Réunion de projet.');
    const act = summaryRow(env, 'day', '2026-10-13', "Temps d'écran : 60 min.", { model: null });
    env.db.raw.prepare('UPDATE summaries SET local_only = 1 WHERE id = ?').run(act);
    const model = cloud('Semaine de projet.');
    expect(await generateWeekly('2026-10-12', env.deps({ online: model }))).toBe('created');
    expect(model.calls).toBe(1);
    expect(userText(model)).not.toContain("Temps d'écran");
    expect(env.db.raw.prepare("SELECT local_only AS l FROM summaries WHERE period = 'week'").get()).toEqual({ l: 0 });
  });

  it('forgotten_fact_never_survives_in_a_summary', async () => {
    const env = setup();
    const ep = episode(env, 'Dîner', { ts: NOW - 1000 });
    const f = fact(env, ep, 'Awa aime le thé');
    // An older summary that quotes the statement, outside the fact's period.
    const old = summaryRow(env, 'day', '2026-10-14', 'Awa aime le thé, a-t-on appris.', { createdAt: NOW + 1 });
    env.store.indexDoc('summary', old, 'Awa aime le thé, a-t-on appris.', Date.UTC(2026, 9, 14), { localOnly: false, tainted: false });
    expect(await generateDaily(TODAY, env.deps({ online: cloud('Dîner ; le thé pour Awa.') }))).toBe('created');
    const docs = () => env.db.raw.prepare("SELECT count(*) AS n FROM memory_docs WHERE kind = 'summary'").get();

    // The agent's forget hides them at once; undo brings them back.
    const { token } = forgetLater(ctxOf(env), [{ kind: 'fact', id: f }], 'agent');
    expect(docs()).toEqual({ n: 0 });
    expect(restoreForgotten(ctxOf(env), token)).toBe(true);
    expect(docs()).toEqual({ n: 2 });

    // The purge empties them and marks them stale.
    forgetLater(ctxOf(env), [{ kind: 'fact', id: f }], 'agent');
    purgeDue(ctxOf(env, () => NOW + GRACE_MS + 1));
    expect(docs()).toEqual({ n: 0 });
    expect(env.db.raw.prepare("SELECT count(*) AS n FROM summaries WHERE content != '' OR stale = 0").get()).toEqual({ n: 0 });
  });

  it('weekly_waits_while_a_quoted_fact_is_being_forgotten', async () => {
    const env = setup();
    const ep = episode(env, 'Dîner', { ts: Date.UTC(2026, 9, 13, 10) });
    const f = fact(env, ep, 'Awa aime le thé');
    // The fact was recorded outside the week; one of the week's dailies quotes it.
    env.db.raw.prepare('UPDATE facts SET recorded_at = ? WHERE id = ?').run(Date.UTC(2026, 9, 1), f);
    summaryRow(env, 'day', '2026-10-19', 'Awa aime le thé, a-t-on appris.');
    forgetLater(ctxOf(env), [{ kind: 'fact', id: f }], 'agent');
    const model = cloud('Semaine : Awa aime le thé.');
    expect(await generateWeekly('2026-10-19', env.deps({ online: model }))).toBe('retry');
    expect(model.calls).toBe(0);
    expect(env.db.raw.prepare("SELECT count(*) AS n FROM summaries WHERE period = 'week'").get()).toEqual({ n: 0 });
  });

  it('weekly_forget_later_mid_call_retries', async () => {
    const env = setup();
    const ep = episode(env, 'Dîner', { ts: Date.UTC(2026, 9, 13, 10) });
    const f = fact(env, ep, 'Awa aime le thé');
    env.db.raw.prepare('UPDATE facts SET recorded_at = ? WHERE id = ?').run(Date.UTC(2026, 9, 1), f);
    summaryRow(env, 'day', '2026-10-19', 'Awa aime le thé, a-t-on appris.');
    const model = new FakeModel([
      () => {
        forgetLater(ctxOf(env), [{ kind: 'fact', id: f }], 'agent');
        return say('Semaine : Awa aime le thé.');
      },
    ]);
    expect(await generateWeekly('2026-10-19', env.deps({ online: model }))).toBe('retry');
    expect(env.db.raw.prepare("SELECT count(*) AS n FROM summaries WHERE period = 'week'").get()).toEqual({ n: 0 });
  });

  it('daily_waits_while_a_fact_of_the_day_is_being_forgotten', async () => {
    const env = setup();
    const ep = episode(env, 'Dîner avec Awa', { ts: NOW - 1000 });
    const f = fact(env, ep, 'Awa aime le thé');
    forgetLater(ctxOf(env), [{ kind: 'fact', id: f }], 'agent');
    const model = cloud('Dîner.');
    expect(await generateDaily(TODAY, env.deps({ online: model }))).toBe('retry');
    expect(model.calls).toBe(0);
  });

  it('content_arriving_during_the_call_makes_the_day_due_again', async () => {
    const env = setup();
    let t = NOW + 60 * 60_000;
    episode(env, 'Matin', { ts: NOW - 1000 });
    const model = new FakeModel([
      () => {
        // Created while the model writes: not in the input.
        t += 1000;
        const id = episode(env, 'Midi', { ts: NOW - 500 });
        env.db.raw.prepare('UPDATE episodes SET created_at = ? WHERE id = ?').run(t, id);
        t += 1000;
        return say('Matin.');
      },
    ]);
    const deps = { ...env.deps({ online: model }), now: () => t };
    expect(await generateDaily(TODAY, deps)).toBe('created');
    expect(missingPeriods(env.db, Date.UTC(2026, 9, 20, 23), 'UTC').days).toContain(TODAY);
  });

  it('next_summary_time_dst', () => {
    const s = readMemorySettings({ get: () => undefined });
    // 01:00 in Paris on 25 October 2026, before the clocks go back at 03:00.
    const now = Date.UTC(2026, 9, 24, 23);
    expect(nextSummaryAt(now, s, 'Europe/Paris')).toBe(Date.UTC(2026, 9, 25, 20, 30));
    // Once 21:30 has passed, the next day's.
    expect(nextSummaryAt(Date.UTC(2026, 9, 25, 21), s, 'Europe/Paris')).toBe(Date.UTC(2026, 9, 26, 20, 30));
  });
});

describe('condense', () => {
  const long = (core: string) => `${core} ${'bavardage sans importance. '.repeat(40)}`;
  const CONDENSED = `Le 12 mars 2026, Awa a décidé de signer le contrat.${' Le reste a été gardé tel quel.'.repeat(13)}`;

  it('keeps_substance_and_audits_counts', async () => {
    const env = setup();
    const ep = episode(env, long('Le 12 mars 2026 Awa a décidé de signer le contrat.'));
    const awa = env.store.insertEntity({ name: 'Awa', kind: 'person', aliases: [], seenAt: NOW, localOnly: false, tainted: false });
    env.store.addMentions(ep, [awa], NOW);
    const before = Buffer.byteLength(env.store.getEpisode(ep)!.content);
    expect(CONDENSED.length).toBeGreaterThanOrEqual(400);
    const model = cloud(CONDENSED);
    expect(await condense(ep, 0.5, env.deps({ online: model }))).toBe('condensed');
    expect(env.store.getEpisode(ep)!.content).toBe(CONDENSED);
    expect(env.db.raw.prepare("SELECT text FROM memory_docs WHERE kind = 'episode' AND ref_id = ?").get(ep)).toMatchObject({
      text: expect.stringContaining('Awa a décidé'),
    });
    const audit = env.db.raw.prepare("SELECT payload_json AS p FROM audit_log WHERE action = 'memory.condense'").get() as { p: string };
    expect(JSON.parse(audit.p)).toEqual({ episodeId: ep, before, after: Buffer.byteLength(CONDENSED), ratio: 0.5 });
    expect(audit.p).not.toContain('contrat');
  });

  it('refuses_output_that_loses_substance', async () => {
    const env = setup();
    const ep = episode(env, long('Le 12 mars 2026 Awa a décidé de signer le contrat.'));
    const awa = env.store.insertEntity({ name: 'Awa', kind: 'person', aliases: [], seenAt: NOW, localOnly: false, tainted: false });
    env.store.addMentions(ep, [awa], NOW);
    const content = env.store.getEpisode(ep)!.content;
    // Drops the person and the date.
    expect(await condense(ep, 0.5, env.deps({ online: cloud('Un contrat a été signé.') }))).toBe('retry');
    expect(env.store.getEpisode(ep)!.content).toBe(content);
  });

  it('refuses_output_below_the_floor', async () => {
    const env = setup();
    const ep = episode(env, long('Le 12 mars 2026 Awa a décidé de signer le contrat.'));
    const content = env.store.getEpisode(ep)!.content;
    // Keeps the numbers and names but is far below 400 characters.
    expect(await condense(ep, 0.1, env.deps({ online: cloud('Le 12 mars 2026, Awa a décidé de signer le contrat.') }))).toBe('retry');
    expect(env.store.getEpisode(ep)!.content).toBe(content);
  });

  it('pinned_important_and_short_untouched', async () => {
    const env = setup();
    const pinned = episode(env, long('Épinglé.'), { pinned: true });
    const important = episode(env, long('Important.'), { importance: 0.9 });
    const short = episode(env, 'Court.');
    const model = cloud('x');
    for (const id of [pinned, important, short]) expect(await condense(id, 0.5, env.deps({ online: model }))).toBe('skipped');
    expect(model.calls).toBe(0);
  });

  it('local_only_condensed_locally_only', async () => {
    const env = setup();
    const ep = episode(env, long('Message de Awa.'), { localOnly: true });
    const online = cloud('x');
    expect(await condense(ep, 0.5, env.deps({ online }))).toBe('waiting_local');
    expect(online.calls).toBe(0);
  });
});

describe('local-only policy and summaries', () => {
  // The owner makes conversations local-only while a summary is being written.
  const makeLocal = (env: Env) => {
    setSetting(env.db, 'privacy.local_only_sources', ['conversations']);
    applyLocalOnlyPolicy(env.db);
  };
  const flagsOf = (env: Env, id: string) =>
    env.db.raw
      .prepare("SELECT s.local_only AS row, (SELECT local_only FROM memory_docs WHERE kind = 'summary' AND ref_id = s.id) AS doc FROM summaries s WHERE s.id = ?")
      .get(id);

  it('daily_policy_reflag_mid_online_call_keeps_nothing_online', async () => {
    const env = setup();
    const ep = episode(env, 'Dîner avec Awa');
    // An older, stale summary of the day: the re-flag marks it local-only.
    const old = summaryRow(env, 'day', '2026-10-19', 'Ancien résumé', { stale: true });
    env.db.raw.prepare('INSERT INTO summary_episodes (summary_id, episode_id) VALUES (?, ?)').run(old, ep);
    env.store.indexDoc('summary', old, 'Ancien résumé', Date.UTC(2026, 9, 19), { localOnly: false, tainted: false });
    const online = new FakeModel([
      () => {
        makeLocal(env);
        return say('Résumé en ligne.');
      },
    ]);
    expect(await generateDaily('2026-10-19', env.deps({ online }))).toBe('retry');
    expect(env.db.raw.prepare('SELECT content FROM summaries WHERE id = ?').get(old)).toEqual({ content: 'Ancien résumé' });
    expect(flagsOf(env, old)).toEqual({ row: 1, doc: 1 });
    // The next attempt never goes online.
    expect(await generateDaily('2026-10-19', env.deps({ online: cloud('x') }))).toBe('waiting_local');
  });

  it('weekly_policy_reflag_mid_online_call_keeps_nothing_online', async () => {
    const env = setup();
    const ep = episode(env, 'Dîner avec Awa', { ts: Date.UTC(2026, 9, 13, 10) });
    const daily = summaryRow(env, 'day', '2026-10-13', 'Dîner avec Awa.');
    env.db.raw.prepare('INSERT INTO summary_episodes (summary_id, episode_id) VALUES (?, ?)').run(daily, ep);
    const online = new FakeModel([
      () => {
        makeLocal(env);
        return say('Semaine en ligne.');
      },
    ]);
    expect(await generateWeekly('2026-10-12', env.deps({ online }))).toBe('retry');
    expect(env.db.raw.prepare("SELECT count(*) AS n FROM summaries WHERE period = 'week'").get()).toEqual({ n: 0 });
    expect(await generateWeekly('2026-10-12', env.deps({ online: cloud('x') }))).toBe('waiting_local');
  });

  it('local_summary_takes_the_current_flags_of_its_inputs', async () => {
    const env = setup();
    episode(env, 'Dîner avec Awa');
    const model = new FakeModel(
      [
        () => {
          makeLocal(env);
          return say('Résumé local.');
        },
      ],
      { kind: 'local', modelId: 'local-y' },
    );
    expect(await generateDaily('2026-10-19', env.deps({ offline: model }))).toBe('created');
    const id = (env.db.raw.prepare("SELECT id FROM summaries WHERE period = 'day'").get() as { id: string }).id;
    expect(flagsOf(env, id)).toEqual({ row: 1, doc: 1 });
  });

  it('rewrite_never_clears_a_local_only_summary', async () => {
    const env = setup();
    episode(env, 'Note ordinaire');
    const old = summaryRow(env, 'day', '2026-10-19', 'Ancien résumé', { stale: true });
    env.db.raw.prepare('UPDATE summaries SET local_only = 1 WHERE id = ?').run(old);
    expect(await generateDaily('2026-10-19', env.deps({ offline: local('Nouveau résumé.') }))).toBe('created');
    expect(flagsOf(env, old)).toEqual({ row: 1, doc: 1 });
  });

  it('reflag_marks_summaries_quoting_a_fact_from_another_day', async () => {
    const env = setup();
    const ep = episode(env, 'Awa au marché', { ts: Date.UTC(2026, 9, 5, 10) });
    const f = fact(env, ep, 'Awa aime le thé');
    env.db.raw.prepare('UPDATE facts SET recorded_at = ? WHERE id = ?').run(Date.UTC(2026, 9, 5, 11), f);
    const daily = summaryRow(env, 'day', '2026-10-19', 'Awa aime le thé, a-t-on appris.');
    env.store.indexDoc('summary', daily, 'Awa aime le thé, a-t-on appris.', Date.UTC(2026, 9, 19), { localOnly: false, tainted: false });
    // The week took that daily as input without quoting the fact.
    const week = summaryRow(env, 'week', '2026-10-19', 'Semaine calme.');
    env.store.indexDoc('summary', week, 'Semaine calme.', Date.UTC(2026, 9, 19), { localOnly: false, tainted: false });
    const other = summaryRow(env, 'day', '2026-10-18', 'Rien à signaler.');
    makeLocal(env);
    expect(flagsOf(env, daily)).toEqual({ row: 1, doc: 1 });
    expect(flagsOf(env, week)).toEqual({ row: 1, doc: 1 });
    expect(flagsOf(env, other)).toEqual({ row: 0, doc: null });
  });

  it('undo_forget_restores_a_summary_with_its_current_flags', () => {
    const env = setup();
    const ep = episode(env, 'Dîner avec Awa');
    const sum = summaryRow(env, 'day', '2026-10-19', 'Dîner avec Awa.');
    env.db.raw.prepare('INSERT INTO summary_episodes (summary_id, episode_id) VALUES (?, ?)').run(sum, ep);
    env.store.indexDoc('summary', sum, 'Dîner avec Awa.', Date.UTC(2026, 9, 19), { localOnly: false, tainted: false });
    const { token } = forgetLater(ctxOf(env), [{ kind: 'episode', id: ep }], 'agent');
    makeLocal(env);
    expect(restoreForgotten(ctxOf(env), token)).toBe(true);
    expect(flagsOf(env, sum)).toEqual({ row: 1, doc: 1 });
  });

  it('deleted_activity_leaves_no_numbers_in_summaries', async () => {
    const days = async () => {
      const env = setup();
      episode(env, 'Travail sur la maquette');
      activity(env, 'Figma', ON_19, ON_19 + 3_600_000);
      activity(env, 'Notes', Date.UTC(2026, 9, 18, 9), Date.UTC(2026, 9, 18, 10));
      expect(await generateDaily('2026-10-19', env.deps({ online: cloud('Journée de travail.') }))).toBe('created');
      expect(await generateDaily('2026-10-18', env.deps({ online: cloud() }))).toBe('created');
      return env;
    };
    const check = (env: Env) => {
      expect(env.db.raw.prepare('SELECT count(*) AS n FROM activity').get()).toEqual({ n: 0 });
      const rows = env.db.raw.prepare('SELECT period_start AS d, stats_json AS s FROM summaries').all() as { d: string; s: string }[];
      expect(rows.map((r) => r.d)).toEqual(['2026-10-19']);
      expect(JSON.parse(rows[0]!.s).activity).toBeUndefined();
      expect(env.db.raw.prepare("SELECT count(*) AS n FROM memory_docs WHERE kind = 'summary'").get()).toEqual({ n: 1 });
      expect(env.db.raw.prepare("SELECT count(*) AS n FROM memory_fts WHERE memory_fts MATCH '\"écran\"'").get()).toEqual({ n: 0 });
    };

    // The owner deletes the two days.
    const deleted = await days();
    forgetNow(ctxOf(deleted), [{ kind: 'activity', from: Date.UTC(2026, 9, 18), to: Date.UTC(2026, 9, 20) }], 'user');
    check(deleted);

    // Retention runs out.
    const expired = await days();
    expireActivity(ctxOf(expired), NOW, 0);
    check(expired);
  });

  it('export_without_activity_has_no_app_numbers', async () => {
    const env = setup();
    episode(env, 'Travail sur la maquette');
    activity(env, 'Figma', ON_19, ON_19 + 3_600_000);
    activity(env, 'Notes', Date.UTC(2026, 9, 18, 9), Date.UTC(2026, 9, 18, 10));
    expect(await generateDaily('2026-10-19', env.deps({ online: cloud('Journée de travail.') }))).toBe('created');
    expect(await generateDaily('2026-10-18', env.deps({ online: cloud() }))).toBe('created');
    const path = join(tmp(), 'sans.json');
    expect(exportMemory(env.db, path, { includeActivity: false }, NOW).summaries).toBe(1);
    const text = readFileSync(path, 'utf8');
    expect(text).not.toContain('bundleId');
    expect(text).not.toContain('Figma');
    expect(JSON.parse(text).summaries[0].stats).toEqual({ conversations: 0, newFacts: 0 });
    const all = join(tmp(), 'avec.json');
    expect(exportMemory(env.db, all, { includeActivity: true }, NOW).summaries).toBe(2);
    expect(readFileSync(all, 'utf8')).toContain('com.exemple.figma');
  });
});
