import { randomUUID } from 'node:crypto';
import type { DailyEvent, Recap } from '@ifa/protocol';
import { appendAudit } from '../../audit/log.js';
import type { Db } from '../../db/open.js';
import type { ToolDeps, SettingsReader } from '../../tools/types.js';
import type { JobRegistry } from '../feed.js';
import { RECAP_CARD_TITLE_FR } from '../phrases.fr.js';
import { consumeNotices, insertRecap, lastRecap, lastSessionEnd, listRules, markRunsRecapped, purgeRecaps } from '../repo.js';
import { automationsSource } from './automations.js';
import { calendarRecapSources } from './calendar.js';
import { composeRecap } from './compose.js';
import { ifaSource } from './ifa.js';
import { noticesSource } from './notices.js';
import { RecapRegistry } from './registry.js';
import { screenSource, type ScreenReader } from './screen.js';
import { applyRules, triage, type TriageDeps } from './triage.js';
import { unavailable, type CollectResult, type RecapItem, type RecapSource } from './types.js';
import { weatherSource } from './weather.js';
import { firstNameSetting } from '../user.js';

const H = 3_600_000;
/** Per source, unless it sets its own (`RecapSource.timeoutMs`); a source still collecting then counts as an error. */
export const COLLECT_TIMEOUT_MS = 30_000;
/** Items kept per source (newest), whatever a source returns. */
const SOURCE_ITEMS_MAX = 300;

/** Integer setting within bounds, else `fallback`. */
function intSetting(settings: SettingsReader, key: string, min: number, max: number, fallback: number): number {
  const v = settings.get(key);
  return typeof v === 'number' && Number.isInteger(v) && v >= min && v <= max ? v : fallback;
}

/** `recap.*` settings with their defaults. `enabled` and `dayStartsAt` drive the session trigger (Task 15). */
export function recapSettings(settings: SettingsReader) {
  const day = settings.get('recap.day_starts_at');
  return {
    enabled: settings.get('recap.enabled') !== false,
    dayStartsAt: typeof day === 'string' && /^([01]\d|2[0-3]):[0-5]\d$/.test(day) ? day : '05:00',
    maxWindowH: intSetting(settings, 'recap.max_window_h', 1, 24 * 30, 72),
    spokenMaxItems: intSetting(settings, 'recap.spoken_max_items', 0, 20, 3),
    retentionDays: intSetting(settings, 'recap.retention_days', 1, 365, 30),
  };
}

/** Every recap source, in the order the panel lists them; each one still obeys its switch and its policy. */
export function createRecapRegistry(deps: {
  db: Db;
  settings: SettingsReader;
  jobs: Pick<JobRegistry, 'finishedSince'>;
  timeZone: () => string;
  /** Weather and calendar reads (network, core); absent: Ifa's own sources only. */
  tools?: ToolDeps;
  /** Step 5's screen reader; null until then. */
  screenReader?: () => ScreenReader | null;
  /** Each Google Agenda read on screen (the calendar automations' read-ahead). */
  onCalendarRead?: (items: RecapItem[]) => void;
}): RecapRegistry {
  const registry = new RecapRegistry();
  const reader = deps.screenReader ?? (() => null);
  registry.register(ifaSource(deps));
  if (deps.tools) for (const s of calendarRecapSources({ core: deps.tools.core, settings: deps.settings, timeZone: deps.timeZone, screenReader: reader, ...(deps.onCalendarRead ? { onRead: deps.onCalendarRead } : {}) })) registry.register(s);
  registry.register(noticesSource(deps));
  registry.register(automationsSource(deps));
  if (deps.tools) registry.register(weatherSource(deps.tools));
  registry.register(screenSource('gmail', reader, deps.settings));
  registry.register(screenSource('whatsapp', reader, deps.settings));
  return registry;
}

export interface RecapRunDeps {
  db: Db;
  settings: SettingsReader;
  registry: Pick<RecapRegistry, 'enabled'>;
  pick: TriageDeps['pick'];
  jobs: Pick<JobRegistry, 'start'>;
  emit: (ev: DailyEvent) => void;
  /** The card, and the spoken recap when the moment allows (`Deliverer.recap`). */
  deliver: (recap: Recap) => Promise<void> | void;
  collectTimeoutMs?: number;
  triageBudgetMs?: number;
}

/** `retry`: only these sources, over an earlier recap's window (a screen read that was `busy`). */
/** `screenHeld`: the Mac is locked (or that is unknown): screen sources are `busy`, not read. */
export type RecapRequest = {
  reason: 'session' | 'manual' | 'retry';
  now: number;
  id?: string;
  retry?: { sources: readonly string[]; since: number; until: number };
  screenHeld?: true;
};

type Collected = { source: RecapSource; status: Recap['sources'][number]['status']; reason: string | null; items: RecapItem[] };

/** Every enabled source at once, each within its deadline; one that throws or is still running then is an error, the others count. */
async function collectAll(sources: RecapSource[], w: { since: number; until: number }, now: number, timeoutMs: number): Promise<Collected[]> {
  return Promise.all(
    sources.map(async (source): Promise<Collected> => {
      const ctrl = new AbortController();
      let timer: ReturnType<typeof setTimeout> | undefined;
      const deadline = new Promise<'timeout'>((resolve) => {
        timer = setTimeout(() => {
          ctrl.abort(new DOMException('recap source timed out', 'TimeoutError'));
          resolve('timeout');
        }, source.timeoutMs ?? timeoutMs);
      });
      try {
        const r = await Promise.race([source.collect(w, { signal: ctrl.signal, now }).catch((): CollectResult => unavailable('error')), deadline]);
        if (r === 'timeout') return { source, status: 'error', reason: 'timeout', items: [] };
        if (r.status === 'unavailable') return { source, status: r.reason === 'error' ? 'error' : 'unavailable', reason: r.reason, items: [] };
        const items = r.items.length > SOURCE_ITEMS_MAX ? [...r.items].sort((a, b) => b.at - a.at).slice(0, SOURCE_ITEMS_MAX) : r.items;
        return { source, status: 'ok', reason: null, items };
      } finally {
        clearTimeout(timer);
      }
    }),
  );
}

/**
 * One recap: the window since the last recap or session (at most `recap.max_window_h` back), every enabled source,
 * the triage, the mute rules, the composed entries and spoken templates; stored with the held notices it told, then
 * announced (`recap_ready`) and delivered. The audit row holds ids, statuses and counts, never content.
 */
export async function runRecap(o: RecapRequest, deps: RecapRunDeps): Promise<Recap> {
  const { db, settings } = deps;
  const cfg = recapSettings(settings);
  const id = o.id ?? randomUUID();
  // A retry keeps the earlier recap's window: what happened since is the next recap's.
  const until = o.retry ? o.retry.until : o.now;
  const from = o.retry ? o.retry.since : Math.max(lastRecap(db)?.until ?? 0, lastSessionEnd(db, until) ?? 0);
  const since = Math.min(until, Math.max(from, until - cfg.maxWindowH * H));
  const job = deps.jobs.start('recap', RECAP_CARD_TITLE_FR);
  try {
    const enabled = deps.registry.enabled(settings).filter((s) => !o.retry || o.retry.sources.includes(s.id));
    const held = (s: RecapSource) => o.screenHeld === true && s.kind === 'screen';
    const read = await collectAll(enabled.filter((s) => !held(s)), { since, until }, o.now, deps.collectTimeoutMs ?? COLLECT_TIMEOUT_MS);
    const collected = enabled.map((s): Collected => read.find((c) => c.source === s) ?? { source: s, status: 'unavailable', reason: 'busy', items: [] });
    const items = collected.flatMap((c) => c.items);
    const rules = listRules(db);
    let model: string | null = null;
    const unmuted = applyRules(items, rules).kept;
    const triaged = await triage(unmuted, {
      db,
      settings,
      recapId: id,
      now: () => o.now,
      ...(deps.triageBudgetMs !== undefined ? { budgetMs: deps.triageBudgetMs } : {}),
      pick: async (p) => {
        const m = await deps.pick(p);
        // The online model when one was used, else the local one.
        if (m && (model === null || !p.localOnly)) model = m.info?.provider ?? 'local';
        return m;
      },
    });
    const kept = applyRules(triaged, rules).kept;
    // A session recap is said inside the greeting, which already names the owner.
    const { entries, spoken, shown } = composeRecap(kept, { maxSpoken: cfg.spokenMaxItems, firstName: o.reason === 'session' ? null : firstNameSetting(settings) });
    const recap: Recap = {
      id,
      createdAt: o.now,
      since,
      until,
      entries,
      spoken,
      sources: collected.map((c) => ({ id: c.source.id, status: c.status, reason: c.reason, count: c.items.length })),
    };
    // Told: what reached the entries, and what a mute rule hid. Items cut by a cap wait for the next recap.
    const ids = (list: RecapItem[]) => new Set(list.map((i) => i.externalId));
    const [shownIds, unmutedIds, triagedIds, keptIds] = [ids(shown), ids(unmuted), ids(triaged), ids(kept)];
    const told = items
      .map((i) => i.externalId)
      .filter((x) => shownIds.has(x) || !unmutedIds.has(x) || (triagedIds.has(x) && !keptIds.has(x)));
    const withPrefix = (prefix: string) => told.filter((x) => x.startsWith(prefix)).map((x) => x.slice(prefix.length));
    db.raw.transaction(() => {
      insertRecap(db, recap);
      consumeNotices(db, withPrefix('notice:'), id);
      markRunsRecapped(db, withPrefix('automation:'), id);
      purgeRecaps(db, o.now - cfg.retentionDays * 24 * H);
      appendAudit(db, {
        actor: 'system',
        action: 'recap.run',
        payload: {
          id,
          reason: o.reason,
          sources: recap.sources.map((s) => ({ id: s.id, status: s.status, count: s.count })),
          important: kept.filter((i) => i.important).length,
          model,
        },
      });
    })();
    deps.emit({ kind: 'recap_ready', recapId: id });
    await deps.deliver(recap);
    return recap;
  } finally {
    job.end();
  }
}
