import type { Db } from '../../db/open.js';
import type { JobRegistry } from '../feed.js';
import { listTasks, recapReminders } from '../repo.js';
import { epochToLocal, localToEpoch } from '../time.js';
import { capText, type RecapItem, type RecapSource } from './types.js';

/** Per kind, at most this many items (the recap keeps 100 entries). */
const ITEMS_MAX = 100;

/** Start of the local day of `ms`, in epoch ms. */
const dayStart = (ms: number, tz: string) => localToEpoch(`${epochToLocal(ms, tz).slice(0, 10)}T00:00`, tz);

/**
 * Ifa's own data: reminders late or due today (and occurrences missed since `since`), open tasks due today or
 * overdue, background jobs finished in the window. Text an untrusted turn touched stays untrusted.
 */
export function ifaSource(deps: { db: Db; timeZone: () => string; jobs: Pick<JobRegistry, 'finishedSince'> }): RecapSource {
  return {
    id: 'ifa',
    kind: 'internal',
    labelFr: 'Ifa',
    async collect(w, ctx) {
      const tz = deps.timeZone();
      // Next local midnight, DST-safe: the day start of a moment well inside tomorrow.
      const endOfToday = dayStart(dayStart(ctx.now, tz) + 30 * 3_600_000, tz);
      const item = (o: Omit<RecapItem, 'sourceId' | 'from'>): RecapItem => ({ sourceId: 'ifa', from: null, ...o });

      const reminders = recapReminders(deps.db, w.since, endOfToday, ITEMS_MAX).map((r) =>
        item({ externalId: `reminder:${r.id}`, at: r.dueAt, kind: 'reminder', subject: r.title, text: capText(r.title), trusted: !r.speechUnsafe, category: 'reminder' }),
      );
      const tasks = listTasks(deps.db, 'open', ITEMS_MAX)
        .filter((t) => t.dueAt !== null && t.dueAt < endOfToday)
        .map((t) =>
          item({ externalId: `task:${t.id}`, at: t.dueAt!, kind: 'task', subject: t.title, text: capText(t.notes ?? t.title), trusted: !t.speechUnsafe, category: 'task' }),
        );
      // Background work only: conversation turns and recaps are not news.
      const jobs = deps.jobs
        .finishedSince(w.since)
        .filter((j) => (j.kind === 'screen_task' || j.kind === 'other') && j.endedAt <= w.until)
        .slice(-ITEMS_MAX)
        .map((j) =>
          item({ externalId: `job:${j.id}`, at: j.endedAt, kind: 'task', subject: j.label, text: j.label, trusted: true, category: 'task' }),
        );
      return { status: 'ok', items: [...reminders, ...tasks, ...jobs] };
    },
  };
}
