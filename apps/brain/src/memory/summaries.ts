import { randomUUID } from 'node:crypto';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { wrapUntrusted } from '../legba/untrusted.js';
import { log } from '../log.js';
import { redact } from '../log/redact.js';
import type { CompleteResult, ModelProvider } from '../models/types.js';
import { recordUsage } from '../models/usage.js';
import { settingsFromDb } from '../tools/registry.js';
import { screenTime } from './activity.js';
import { localDateTime } from './dates.js';
import { chooseMemoryModel, type MemoryModelEnv } from './models.js';
import { cleanText, normName } from './normalize.js';
import { CONDENSE_SYSTEM_PROMPT, SUMMARY_DAILY_SYSTEM_PROMPT, SUMMARY_WEEKLY_SYSTEM_PROMPT } from './prompts.js';
import { readMemorySettings, type MemorySettings } from './settings.js';
import type { MemoryStore } from './store.js';

/**
 * Summaries are keyed by the local day their period starts (`period_start`, `YYYY-MM-DD`); `period_end` is the
 * epoch ms of the local midnight that ends it (exclusive). Their document is dated at the local start.
 */
export interface SummaryDeps {
  db: Db;
  store: MemoryStore;
  env: MemoryModelEnv;
  signal: AbortSignal;
  now: () => number;
  timeZone: string;
  /**
   * Extra sections of a day (tasks and reminders of step 6), given to the model as data. Their flags fold into the
   * summary's: a local-only section keeps the whole summary off online models, a tainted one taints it.
   */
  sections?: ((day: string) => SummarySection | null)[];
}

export interface SummarySection {
  text: string;
  localOnly: boolean;
  tainted: boolean;
}

export type SummaryOutcome = 'created' | 'empty' | 'waiting_local' | 'retry';

const DAY_MS = 86_400_000;
const MAX_CHARS = 1_200;
const EXCERPT = 300;
const BUDGET = { online: 30_000, local: 9_000 } as const;
const TIMEOUT_MS = { online: 60_000, local: 90_000 } as const;
const WEEK_FACTS = 15;
const SCREEN_TIME_LABEL: Record<string, string> = { fr: "Temps d'écran", en: 'Screen time' };

const keyFormats = new Map<string, Intl.DateTimeFormat>();
/** `YYYY-MM-DD` of instant `at` in `timeZone` (unknown zone: UTC). */
export function dayKey(at: number, timeZone: string): string {
  let f = keyFormats.get(timeZone);
  if (!f) {
    const o: Intl.DateTimeFormatOptions = { year: 'numeric', month: '2-digit', day: '2-digit' };
    try {
      f = new Intl.DateTimeFormat('en-CA', { ...o, timeZone });
    } catch {
      f = new Intl.DateTimeFormat('en-CA', { ...o, timeZone: 'UTC' });
    }
    keyFormats.set(timeZone, f);
  }
  return f.format(at);
}

const parts = (key: string) => key.split('-').map(Number) as [number, number, number];
/** Day key `n` civil days after `key`. */
const addDays = (key: string, n: number) => {
  const [y, m, d] = parts(key);
  return new Date(Date.UTC(y, m - 1, d + n)).toISOString().slice(0, 10);
};
/** 0 = Monday … 6 = Sunday. */
const weekdayOf = (key: string) => {
  const [y, m, d] = parts(key);
  return (new Date(Date.UTC(y, m - 1, d)).getUTCDay() + 6) % 7;
};
/** Local time `minutes` past midnight on day `key`. */
const at = (key: string, minutes: number, timeZone: string) => {
  const [y, m, d] = parts(key);
  return localDateTime(y, m, d, minutes, timeZone)!;
};
const startOf = (key: string, timeZone: string) => at(key, 0, timeZone);
const minutesOf = (hhmm: string) => {
  const [h, m] = hhmm.split(':').map(Number);
  return h! * 60 + m!;
};

/** Monday of the week holding `at`. */
export function weekStartKey(at: number, timeZone: string): string {
  const day = dayKey(at, timeZone);
  return addDays(day, -weekdayOf(day));
}

/** Next local `dailyAt` strictly after `now`. */
export function nextSummaryAt(now: number, s: MemorySettings, timeZone: string): number {
  const today = dayKey(now, timeZone);
  const t = at(today, minutesOf(s.dailyAt), timeZone);
  return t > now ? t : at(addDays(today, 1), minutesOf(s.dailyAt), timeZone);
}

/** Periods with something to summarise and no summary yet (or a stale one; never a suppressed one), oldest first. */
export function missingPeriods(db: Db, now: number, timeZone: string): { days: string[]; weeks: string[] } {
  const s = readMemorySettings(settingsFromDb(db));
  const today = dayKey(now, timeZone);
  const due = (key: string) => now >= at(key, minutesOf(s.dailyAt), timeZone);
  // A summary is current unless stale, or content arrived after it was written; a suppressed one always is.
  const dayNeeds = db.raw.prepare(
    `SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM summaries s WHERE period = 'day' AND period_start = :key AND (suppressed = 1 OR (stale = 0
       AND NOT EXISTS (SELECT 1 FROM episodes WHERE ts >= :from AND ts < :to AND forget_at IS NULL AND created_at > s.created_at)
       AND NOT EXISTS (SELECT 1 FROM facts WHERE recorded_at >= :from AND recorded_at < :to AND forget_at IS NULL AND recorded_at > s.created_at))))`,
  );
  const weekNeeds = db.raw.prepare(
    `SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM summaries s WHERE period = 'week' AND period_start = :key AND (suppressed = 1 OR (stale = 0
       AND NOT EXISTS (SELECT 1 FROM summaries d WHERE d.period = 'day' AND d.period_start >= :key AND d.period_start < :end
         AND d.model IS NOT NULL AND d.suppressed = 0 AND d.created_at > s.created_at))))`,
  );

  const dayCandidates = [...Array.from({ length: 7 }, (_, i) => addDays(today, -7 + i)), ...(due(today) ? [today] : [])];
  const lived = db.raw.prepare(
    `SELECT 1 WHERE EXISTS (SELECT 1 FROM episodes WHERE ts >= :from AND ts < :to AND forget_at IS NULL)
       OR EXISTS (SELECT 1 FROM activity WHERE started_at < :to AND ended_at > :from)`,
  );
  const days = dayCandidates.filter((key) => {
    const range = { from: startOf(key, timeZone), to: startOf(addDays(key, 1), timeZone) };
    return lived.get(range) !== undefined && dayNeeds.get({ key, ...range }) !== undefined;
  });

  // `weeklyDay` counts from Sunday (0); weeks start on Monday.
  const thisWeek = weekStartKey(now, timeZone);
  const weekDue = due(addDays(thisWeek, (s.weeklyDay + 6) % 7));
  const weekCandidates = [...[4, 3, 2, 1].map((n) => addDays(thisWeek, -7 * n)), ...(weekDue ? [thisWeek] : [])];
  const hasDailies = db.raw.prepare(
    `SELECT 1 FROM summaries WHERE period = 'day' AND period_start >= ? AND period_start < ? AND content != '' AND model IS NOT NULL AND suppressed = 0 LIMIT 1`,
  );
  const weeks = weekCandidates.filter(
    (key) => hasDailies.get(key, addDays(key, 7)) !== undefined && weekNeeds.get({ key, end: addDays(key, 7) }) !== undefined,
  );
  return { days, weeks };
}

type Block = { text: string; localOnly: boolean; tainted: boolean };

/** Data blocks, wrapped one by one, until the budget is spent. */
function wrapBlocks(blocks: { source: string; content: string }[], budget: number): string[] {
  const out: string[] = [];
  let used = 0;
  for (const b of blocks) {
    const { text } = wrapUntrusted({ source: b.source, content: redact(b.content) });
    if (used + text.length > budget) break;
    used += text.length;
    out.push(text);
  }
  return out;
}

/** One model call for a summary; `null` result: retry later. */
async function summarise(
  deps: SummaryDeps,
  label: string,
  system: string,
  flags: { localOnly: boolean },
  body: (online: boolean) => string,
  maxChars = MAX_CHARS,
): Promise<{ text: string; model: string } | 'waiting_local' | 'retry'> {
  const chosen = await chooseMemoryModel(flags, deps.env);
  if (!chosen) return 'waiting_local';
  const { client, role } = chosen;
  let res: CompleteResult;
  try {
    res = await client.complete({
      system,
      messages: [{ role: 'user', content: body(client.online) }],
      tools: [],
      signal: AbortSignal.any([deps.signal, AbortSignal.timeout(client.online ? TIMEOUT_MS.online : TIMEOUT_MS.local)]),
      maxOutputTokens: 800,
    });
  } catch (e) {
    if (!deps.signal.aborted) log.warn('memory summary failed:', e instanceof Error ? e.name : 'error');
    return 'retry';
  }
  try {
    recordUsage(deps.db, {
      ts: deps.now(),
      turnId: `memory:${label}`,
      role,
      provider: client.provider as ModelProvider,
      model: client.modelId,
      inputTokens: res.usage.inputTokens,
      outputTokens: res.usage.outputTokens,
    });
  } catch (e) {
    log.warn('memory summary usage not recorded:', e instanceof Error ? e.name : 'error');
  }
  const text = cleanText(redact(res.text), maxChars);
  return text ? { text, model: `${client.online ? 'online' : 'local'}:${client.modelId}` } : 'retry';
}

/**
 * Any episode or fact of `[from, to)`, or any fact quoted by one of `texts` (a week's dailies), waiting out a
 * forget's grace period: the summary waits for the purge.
 */
const pendingForget = (db: Db, from: number, to: number, texts: string[] = []) =>
  db.raw.prepare('SELECT 1 FROM episodes WHERE ts >= ? AND ts < ? AND forget_at IS NOT NULL LIMIT 1').get(from, to) !== undefined ||
  db.raw.prepare('SELECT 1 FROM facts WHERE recorded_at >= ? AND recorded_at < ? AND forget_at IS NOT NULL LIMIT 1').get(from, to) !== undefined ||
  (texts.length > 0 &&
    db.raw
      .prepare("SELECT 1 FROM facts f, json_each(?) t WHERE f.forget_at IS NOT NULL AND f.statement != '' AND instr(t.value, f.statement) > 0 LIMIT 1")
      .get(JSON.stringify(texts)) !== undefined);

const suppressed = (db: Db, period: string, key: string) =>
  db.raw.prepare('SELECT 1 FROM summaries WHERE period = ? AND period_start = ? AND suppressed = 1').get(period, key) !== undefined;

/** The input of a summary, read before the model call. */
type Inputs = { episodeIds: string[]; factIds: string[]; dailies?: { id: string; content: string; createdAt: number }[] };

/** Every input still there, not being forgotten, and (dailies) unchanged. */
function inputsIntact(db: Db, i: Inputs): boolean {
  const live = (table: string) => db.raw.prepare(`SELECT 1 FROM ${table} WHERE id = ? AND forget_at IS NULL`);
  const ep = live('episodes');
  const fact = live('facts');
  const daily = db.raw.prepare('SELECT 1 FROM summaries WHERE id = ? AND content = ? AND created_at = ? AND suppressed = 0');
  return (
    i.episodeIds.every((id) => ep.get(id) !== undefined) &&
    i.factIds.every((id) => fact.get(id) !== undefined) &&
    (i.dailies ?? []).every((d) => daily.get(d.id, d.content, d.createdAt) !== undefined)
  );
}

/** OR of the stored flags of the inputs, read now. */
function currentFlags(db: Db, i: Inputs): { localOnly: boolean; tainted: boolean } {
  const ids = (list: string[]) => JSON.stringify(list);
  const r = db.raw
    .prepare(
      `SELECT max(local_only) AS l, max(tainted) AS t FROM (
         SELECT local_only, tainted FROM episodes WHERE id IN (SELECT value FROM json_each(?))
         UNION ALL SELECT local_only, tainted FROM facts WHERE id IN (SELECT value FROM json_each(?))
         UNION ALL SELECT local_only, tainted FROM summaries WHERE id IN (SELECT value FROM json_each(?)))`,
    )
    .get(ids(i.episodeIds), ids(i.factIds), ids((i.dailies ?? []).map((d) => d.id))) as { l: number | null; t: number | null };
  return { localOnly: r.l === 1, tainted: r.t === 1 };
}

/** Writes (or rewrites) the summary of a period, its episode links and its document. */
function saveSummary(
  deps: SummaryDeps,
  s: {
    period: 'day' | 'week';
    key: string;
    from: number;
    to: number;
    content: string;
    stats: unknown;
    flags: { localOnly: boolean; tainted: boolean };
    model: string | null;
    inputs: Inputs;
    /** When the inputs were read: content arriving later makes the period due again. */
    readAt: number;
  },
): boolean {
  const { db } = deps;
  return db.raw.transaction(() => {
    // Forgotten, changed or suppressed while the model was writing: keep nothing.
    const quoted = (s.inputs.dailies ?? []).map((d) => d.content);
    if (pendingForget(db, s.from, s.to, quoted) || suppressed(db, s.period, s.key) || !inputsIntact(db, s.inputs)) return false;
    // The policy may have re-flagged an input during the call: an online result is dropped, any result takes the flags.
    const now = currentFlags(db, s.inputs);
    if (now.localOnly && !s.flags.localOnly && s.model?.startsWith('online:')) return false;
    const flags = { localOnly: s.flags.localOnly || now.localOnly, tainted: s.flags.tainted || now.tainted };
    const row = db.raw
      .prepare(
        `INSERT INTO summaries (id, period, period_start, period_end, content, stats_json, local_only, tainted, model, stale, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)
         ON CONFLICT (period, period_start) DO UPDATE SET period_end = excluded.period_end, content = excluded.content,
           stats_json = excluded.stats_json, local_only = max(local_only, excluded.local_only), tainted = excluded.tainted,
           model = excluded.model, stale = 0, created_at = excluded.created_at
         RETURNING id, local_only AS localOnly`,
      )
      .get(randomUUID(), s.period, s.key, s.to, s.content, JSON.stringify(s.stats), +flags.localOnly, +flags.tainted, s.model, s.readAt) as {
      id: string;
      localOnly: number;
    };
    db.raw.prepare('DELETE FROM summary_episodes WHERE summary_id = ?').run(row.id);
    const link = db.raw.prepare('INSERT OR IGNORE INTO summary_episodes (summary_id, episode_id) VALUES (?, ?)');
    for (const e of s.inputs.episodeIds) link.run(row.id, e);
    deps.store.indexDoc('summary', row.id, s.content, s.from, { localOnly: row.localOnly === 1, tainted: flags.tainted });
    return true;
  })();
}

/** The day's summary: its episodes and new facts as data; activity only as numbers, never sent to a model. */
export async function generateDaily(day: string, deps: SummaryDeps): Promise<SummaryOutcome> {
  const { db, timeZone } = deps;
  const from = startOf(day, timeZone);
  const to = startOf(addDays(day, 1), timeZone);
  if (suppressed(db, 'day', day)) return 'empty';
  if (pendingForget(db, from, to)) return 'retry';
  const readAt = deps.now();
  const settings = readMemorySettings(settingsFromDb(db));

  const episodes = db.raw
    .prepare(
      `SELECT id, title, content, local_only AS localOnly, tainted, conversation_id AS conv, source FROM episodes
       WHERE ts >= ? AND ts < ? AND forget_at IS NULL ORDER BY importance DESC, ts`,
    )
    .all(from, to) as { id: string; title: string; content: string; localOnly: number; tainted: number; conv: string | null; source: string }[];
  const facts = db.raw
    .prepare('SELECT id, statement, local_only AS localOnly, tainted FROM facts WHERE recorded_at >= ? AND recorded_at < ? AND forget_at IS NULL ORDER BY importance DESC')
    .all(from, to) as { id: string; statement: string; localOnly: number; tainted: number }[];
  const sections = (deps.sections ?? []).flatMap((f) => {
    const s = f(day);
    return s ? [s] : [];
  });
  const screen = screenTime(db, { from, to });
  const conversations = new Set(episodes.filter((e) => e.source === 'conversation' && e.conv).map((e) => e.conv)).size;
  const stats = { conversations, newFacts: facts.length, activity: screen.apps };
  const inputs: Block[] = [
    ...episodes.map((e) => ({ text: e.title, localOnly: e.localOnly === 1, tainted: e.tainted === 1 })),
    ...facts.map((f) => ({ text: f.statement, localOnly: f.localOnly === 1, tainted: f.tainted === 1 })),
    ...sections,
  ];

  if (episodes.length === 0 && facts.length === 0 && sections.length === 0) {
    if (screen.apps.length === 0) return 'empty';
    // Numbers only, from activity (always local-only data).
    const label = SCREEN_TIME_LABEL[settings.language.slice(0, 2)] ?? SCREEN_TIME_LABEL.fr;
    const ok = saveSummary(deps, {
      period: 'day',
      key: day,
      from,
      to,
      content: `${label} : ${screen.totalMinutes} min.`,
      stats,
      flags: { localOnly: true, tainted: false },
      model: null,
      inputs: { episodeIds: [], factIds: [] },
      readAt,
    });
    return ok ? 'created' : 'retry';
  }

  const flags = { localOnly: inputs.some((i) => i.localOnly), tainted: inputs.some((i) => i.tainted) };
  const out = await summarise(deps, `summary:${day}`, SUMMARY_DAILY_SYSTEM_PROMPT, flags, (online) => {
    const blocks = wrapBlocks(
      [
        ...episodes.map((e) => ({ source: 'memory_episode', content: `${e.title}\n${Array.from(redact(e.content)).slice(0, EXCERPT).join('')}` })),
        ...(facts.length > 0 ? [{ source: 'memory_facts', content: facts.map((f) => `- ${f.statement}`).join('\n') }] : []),
        ...sections.map((section) => ({ source: 'memory_section', content: section.text })),
      ],
      online ? BUDGET.online : BUDGET.local,
    );
    return [`Day: ${day} (${timeZone})`, `Language: ${settings.language}`, `Conversations: ${conversations}`, '', ...blocks].join('\n');
  });
  if (typeof out === 'string') return out;
  const read = { episodeIds: episodes.map((e) => e.id), factIds: facts.map((f) => f.id) };
  return saveSummary(deps, { period: 'day', key: day, from, to, content: out.text, stats, flags, model: out.model, inputs: read, readAt })
    ? 'created'
    : 'retry';
}

/** The week's summary (Monday `weekStart`): its daily summaries and its most important new facts, as data. */
export async function generateWeekly(weekStart: string, deps: SummaryDeps): Promise<SummaryOutcome> {
  const { db, timeZone } = deps;
  const end = addDays(weekStart, 7);
  const from = startOf(weekStart, timeZone);
  const to = startOf(end, timeZone);
  if (suppressed(db, 'week', weekStart)) return 'empty';
  const readAt = deps.now();
  const settings = readMemorySettings(settingsFromDb(db));

  const dailies = db.raw
    .prepare(
      // Activity-only days (no model) hold screen time: never model input.
      `SELECT id, period_start AS day, content, local_only AS localOnly, tainted, created_at AS createdAt FROM summaries
       WHERE period = 'day' AND period_start >= ? AND period_start < ? AND content != '' AND model IS NOT NULL AND suppressed = 0
       ORDER BY period_start`,
    )
    .all(weekStart, end) as { id: string; day: string; content: string; localOnly: number; tainted: number; createdAt: number }[];
  const facts = db.raw
    .prepare(
      `SELECT id, statement, local_only AS localOnly, tainted FROM facts WHERE recorded_at >= ? AND recorded_at < ? AND forget_at IS NULL
       ORDER BY importance DESC LIMIT ${WEEK_FACTS}`,
    )
    .all(from, to) as { id: string; statement: string; localOnly: number; tainted: number }[];
  if (dailies.length === 0 && facts.length === 0) return 'empty';
  if (pendingForget(db, from, to, dailies.map((d) => d.content))) return 'retry';
  const inputs = [...dailies, ...facts];
  const flags = { localOnly: inputs.some((i) => i.localOnly === 1), tainted: inputs.some((i) => i.tainted === 1) };
  const episodeIds = (
    db.raw
      .prepare(`SELECT DISTINCT episode_id AS id FROM summary_episodes WHERE summary_id IN (${dailies.map(() => '?').join(', ') || "''"})`)
      .all(...dailies.map((d) => d.id)) as { id: string }[]
  ).map((r) => r.id);
  const out = await summarise(deps, `summary:week:${weekStart}`, SUMMARY_WEEKLY_SYSTEM_PROMPT, flags, (online) => {
    const blocks = wrapBlocks(
      [
        ...dailies.map((d) => ({ source: 'memory_summary', content: `${d.day}\n${d.content}` })),
        ...(facts.length > 0 ? [{ source: 'memory_facts', content: facts.map((f) => `- ${f.statement}`).join('\n') }] : []),
      ],
      online ? BUDGET.online : BUDGET.local,
    );
    return [`Week: ${weekStart} to ${addDays(weekStart, 6)} (${timeZone})`, `Language: ${settings.language}`, '', ...blocks].join('\n');
  });
  if (typeof out === 'string') return out;
  const stats = { days: dailies.length, newFacts: facts.length };
  const weekInputs = { episodeIds, factIds: facts.map((f) => f.id), dailies };
  return saveSummary(deps, { period: 'week', key: weekStart, from, to, content: out.text, stats, flags, model: out.model, inputs: weekInputs, readAt })
    ? 'created'
    : 'retry';
}

/** Below this an episode is not condensed: there is nothing left to drop. */
export const CONDENSE_FLOOR_CHARS = 400;
/** Episodes this important (or pinned) are never condensed. */
export const CONDENSE_KEEP_IMPORTANCE = 0.7;

/** Numbers and dates of a text (« 12 », « 2026 », « 12/03 »). */
const numbers = (t: string) => new Set(t.match(/\d+(?:[/.:-]\d+)*/g) ?? []);

/**
 * Storage pressure only, never by default (owner decision): rewrites an episode to about `ratio` of its length,
 * never below `CONDENSE_FLOOR_CHARS`. The output must keep every number and date of the episode and the name of
 * every entity it mentions, or nothing is written. Pinned and important episodes are untouched; local-only
 * ones only ever reach a local model. Facts live in their own table and are not touched. Audited with ids and
 * byte counts only.
 */
export async function condense(id: string, ratio: number, deps: SummaryDeps): Promise<'condensed' | 'skipped' | 'waiting_local' | 'retry'> {
  const { db, store } = deps;
  const ep = store.getEpisode(id);
  if (!ep || ep.pinned || ep.forgetAt !== null || ep.importance >= CONDENSE_KEEP_IMPORTANCE) return 'skipped';
  const target = Math.max(CONDENSE_FLOOR_CHARS, Math.round(ep.content.length * Math.min(1, Math.max(0, ratio))));
  if (ep.content.length <= target) return 'skipped';

  const names = (
    db.raw.prepare('SELECT n.name FROM episode_entities m JOIN entities n ON n.id = m.entity_id WHERE m.episode_id = ?').all(id) as { name: string }[]
  ).map((r) => r.name);
  const out = await summarise(deps, `condense:${id}`, CONDENSE_SYSTEM_PROMPT, { localOnly: ep.localOnly }, () => {
    const { text } = wrapUntrusted({ source: 'memory_episode', content: redact(ep.content) });
    return `Shorten to at most ${target} characters.\n\n${text}`;
  }, ep.content.length);
  if (typeof out === 'string') return out;

  const kept = normName(out.text);
  const lost =
    out.text.length >= ep.content.length ||
    out.text.length < Math.min(CONDENSE_FLOOR_CHARS, ep.content.length) ||
    names.some((n) => normName(n) && !kept.includes(normName(n))) ||
    [...numbers(ep.content)].some((n) => !numbers(out.text).has(n));
  if (lost) return 'retry';

  const written = db.raw.transaction(() => {
    // Changed, pinned, made important or being forgotten meanwhile: leave it.
    const r = db.raw
      .prepare('UPDATE episodes SET content = ? WHERE id = ? AND content = ? AND pinned = 0 AND forget_at IS NULL AND importance < ?')
      .run(out.text, id, ep.content, CONDENSE_KEEP_IMPORTANCE);
    if (r.changes === 0) return false;
    store.reindex('episode', id);
    appendAudit(db, {
      actor: 'system',
      action: 'memory.condense',
      payload: { episodeId: id, before: Buffer.byteLength(ep.content), after: Buffer.byteLength(out.text), ratio },
    });
    return true;
  })();
  return written ? 'condensed' : 'retry';
}
