import type { ActivitySpan, Recap } from '@ifa/protocol';
import { totals, type ScreenTime, type ScreenTimeQuery } from '../../src/daily/activity.js';
import { DEFAULT_REMINDER_CFG, act, isActionable, isActive, newReminder, type ReminderRow } from '../../src/daily/reminders.js';
import { cleanText, type TaskRow } from '../../src/daily/repo.js';
import type { DailyApi } from '../../src/tools/types.js';

/** In-memory `DailyApi` over the real reminder state machine; records every mutation with its actor. */
export class FakeDaily implements DailyApi {
  readonly reminders = new Map<string, ReminderRow>();
  readonly tasks = new Map<string, TaskRow>();
  readonly log: { op: string; id: string; by: 'user' | 'agent'; action?: string }[] = [];
  /** Stored activity spans, oldest first. */
  readonly spans: ActivitySpan[] = [];
  private n = 0;

  constructor(
    private readonly now: () => number,
    private readonly tz: string,
  ) {}

  createReminder(r: Parameters<DailyApi['createReminder']>[0]): ReminderRow {
    const row = newReminder(
      { ...r, id: `r${++this.n}`, title: cleanText(r.title), prealertMin: r.prealertMin ?? 5, channel: r.channel ?? 'both' },
      this.now(),
      this.tz,
    );
    this.reminders.set(row.id, row);
    this.log.push({ op: 'createReminder', id: row.id, by: r.createdBy });
    return row;
  }

  actOnReminder(id: string, action: Parameters<DailyApi['actOnReminder']>[1], by: 'user' | 'agent'): ReminderRow | null {
    const row = this.reminders.get(id);
    if (!row || !isActionable(row.state)) return null;
    const next = act(row, action, this.now(), DEFAULT_REMINDER_CFG, this.tz);
    this.reminders.set(id, next);
    this.log.push({ op: 'actOnReminder', id, by, action: action.action });
    return next;
  }

  restoreReminder(before: ReminderRow, expectedUpdatedAt: number, by: 'user' | 'agent'): boolean {
    if (this.reminders.get(before.id)?.updatedAt !== expectedUpdatedAt) return false;
    this.reminders.set(before.id, before);
    this.log.push({ op: 'restoreReminder', id: before.id, by });
    return true;
  }

  reminderForTask(taskId: string): ReminderRow | null {
    return [...this.reminders.values()].find((r) => r.taskId === taskId && isActive(r.state)) ?? null;
  }

  listReminders(status: 'active' | 'done' | 'all', limit: number): ReminderRow[] {
    const rows = [...this.reminders.values()].filter((r) =>
      status === 'all' ? true : status === 'active' ? isActionable(r.state) : r.state === 'done' || r.state === 'cancelled',
    );
    return rows.sort((a, b) => Number(b.state === 'ringing') - Number(a.state === 'ringing') || a.dueAt - b.dueAt).slice(0, limit);
  }

  ringing(): ReminderRow[] {
    return [...this.reminders.values()].filter((r) => r.state === 'ringing');
  }

  addTask(t: Parameters<DailyApi['addTask']>[0]): TaskRow {
    const now = this.now();
    const row: TaskRow = {
      id: `t${++this.n}`,
      title: cleanText(t.title),
      notes: t.notes ?? null,
      dueAt: t.dueAt ?? null,
      status: 'open',
      createdAt: now,
      updatedAt: now,
      doneAt: null,
      createdBy: t.createdBy,
      speechUnsafe: t.speechUnsafe,
    };
    this.tasks.set(row.id, row);
    this.log.push({ op: 'addTask', id: row.id, by: t.createdBy });
    return row;
  }

  updateTask(id: string, patch: Parameters<DailyApi['updateTask']>[1], by: 'user' | 'agent'): boolean {
    const t = this.tasks.get(id);
    if (!t || t.status === 'deleted') return false;
    const status = patch.status ?? t.status;
    const speechUnsafe = t.speechUnsafe || (patch.speechUnsafe ?? false);
    this.tasks.set(id, { ...t, ...patch, speechUnsafe, status, doneAt: status === 'done' ? this.now() : null, updatedAt: this.now() });
    this.log.push({ op: 'updateTask', id, by });
    return true;
  }

  listTasks(status: 'open' | 'done' | 'all', limit: number): TaskRow[] {
    return [...this.tasks.values()]
      .filter((t) => (status === 'all' ? t.status !== 'deleted' : t.status === status))
      .slice(0, limit);
  }

  removeTask(id: string, by: 'user' | 'agent'): boolean {
    const t = this.tasks.get(id);
    if (!t || t.status === 'deleted') return false;
    this.tasks.set(id, { ...t, status: 'deleted' });
    this.log.push({ op: 'removeTask', id, by });
    return true;
  }

  restoreTask(id: string, status: 'open' | 'done', by: 'user' | 'agent'): boolean {
    const t = this.tasks.get(id);
    if (!t || t.status !== 'deleted') return false;
    this.tasks.set(id, { ...t, status });
    this.log.push({ op: 'restoreTask', id, by });
    return true;
  }

  // Recap feedback against the real `DailyService`: recap-triage.test.ts.
  recap(): null {
    return null;
  }

  async runRecap(reason: 'session' | 'manual'): Promise<Recap> {
    this.log.push({ op: 'runRecap', id: reason, by: 'agent' });
    return { id: `recap${++this.n}`, createdAt: this.now(), since: this.now(), until: this.now(), entries: [], spoken: 'Rien.', sources: [] };
  }

  addMuteRule(_rule: unknown, by: 'user' | 'agent'): number {
    this.log.push({ op: 'addMuteRule', id: String(++this.n), by });
    return this.n;
  }

  deleteRule(id: number, by: 'user' | 'agent'): boolean {
    this.log.push({ op: 'deleteRule', id: String(id), by });
    return true;
  }

  screenTime(q: ScreenTimeQuery): ScreenTime {
    return totals(this.spans, q);
  }
}

/** A fake with one scheduled reminder (« pain »), one ringing (« banque ») and one open task (« lait »). */
export function seededDaily(now: () => number, tz: string): FakeDaily {
  const daily = new FakeDaily(now, tz);
  const base = { createdBy: 'user' as const, speechUnsafe: false, turnId: null };
  daily.createReminder({ ...base, title: 'Acheter du pain', at: now() + 3_600_000 });
  const ringing = daily.createReminder({ ...base, title: 'Appeler la banque', at: now() + 60_000 });
  daily.reminders.set(ringing.id, { ...ringing, state: 'ringing', dueAt: now() - 60_000 });
  daily.addTask({ title: 'Acheter du lait', createdBy: 'user', speechUnsafe: false });
  daily.log.length = 0;
  return daily;
}
