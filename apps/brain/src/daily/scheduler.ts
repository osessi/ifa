import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { log } from '../log.js';
import { act as applyAction, advance, isActive, rezone, type AlertSpec, type ReminderAction, type ReminderCfg, type ReminderRow } from './reminders.js';
import { dueReminders, getReminder, listReminders, nextFireAt, rezoneCandidates, updateReminder } from './repo.js';

/** The timer never waits longer, so a wall-clock drift or a zone change is caught within this delay. */
export const MAX_TIMER_MS = 6 * 3_600_000;

export interface SchedulerDeps {
  db: Db;
  now: () => number;
  timeZone: () => string;
  cfg: () => ReminderCfg;
  deliver: (a: AlertSpec, r: ReminderRow) => void;
  setTimer?: typeof setTimeout;
  clearTimer?: typeof clearTimeout;
}

/**
 * One timer on the earliest fire time; all state lives in the database, so a restart resumes where it was.
 * `next_fire_at` only moves forward through `advance`, so a backwards clock jump never re-fires anything.
 */
export class Scheduler {
  private timer: ReturnType<typeof setTimeout> | null = null;
  private running = false;
  private paused = false;
  private readonly setTimer: typeof setTimeout;
  private readonly clearTimer: typeof clearTimeout;

  constructor(private readonly deps: SchedulerDeps) {
    this.setTimer = deps.setTimer ?? setTimeout;
    this.clearTimer = deps.clearTimer ?? clearTimeout;
  }

  /** Reconciles, then re-announces once each reminder still ringing from before (its card is replaced, not added). */
  start(): void {
    this.running = true;
    const fired = this.run();
    for (const r of listReminders(this.deps.db, 'active', 200)) {
      if (r.state !== 'ringing' || fired.has(r.id)) continue;
      this.deliver({ type: 'reminder', reminderId: r.id, at: r.dueAt, late: r.late, superseded: true }, r);
    }
  }

  /** Fires what is due (once per reminder, whatever the time missed) and re-arms the timer. No-op while paused. */
  reconcile(): void {
    this.run();
  }

  /** Sleep or lock: nothing fires and follow-ups do not accumulate until `resume`. */
  pause(_reason: 'sleep' | 'lock'): void {
    this.paused = true;
    this.disarm();
  }

  resume(): void {
    this.paused = false;
    this.run();
  }

  stop(): void {
    this.running = false;
    this.disarm();
  }

  /** Applies an owner or agent action; null if the reminder is unknown or already finished. */
  act(id: string, action: ReminderAction): ReminderRow | null {
    const { db } = this.deps;
    const row = getReminder(db, id);
    if (!row || !isActive(row.state)) return null;
    const next = applyAction(row, action, this.deps.now(), this.deps.cfg(), this.deps.timeZone());
    db.raw.transaction(() => {
      updateReminder(db, id, next);
      appendAudit(db, { actor: 'system', action: 'reminder.acted', payload: { id, action: action.action } });
    })();
    this.run();
    return next;
  }

  /** Ids delivered by this pass. */
  private run(): Set<string> {
    const fired = new Set<string>();
    if (!this.running || this.paused) return fired;
    const { db } = this.deps;
    const now = this.deps.now();
    const tz = this.deps.timeZone();
    const cfg = this.deps.cfg();
    const out: [AlertSpec, ReminderRow][] = [];
    db.raw.transaction(() => {
      for (const r of rezoneCandidates(db, tz)) {
        try {
          updateReminder(db, r.id, rezone(r, now, tz));
        } catch (e) {
          this.drop(r, e);
        }
      }
      for (const r of dueReminders(db, now)) {
        let step: ReturnType<typeof advance>;
        try {
          step = advance(r, now, cfg, tz);
        } catch (e) {
          this.drop(r, e);
          continue;
        }
        updateReminder(db, r.id, step.row);
        if (!step.fire) continue;
        appendAudit(db, {
          actor: 'system',
          action: 'reminder.fired',
          payload: { id: r.id, type: step.fire.type, late: step.fire.late },
        });
        out.push([step.fire, step.row]);
      }
    })();
    for (const [a, r] of out) {
      fired.add(r.id);
      this.deliver(a, r);
    }
    this.arm(now);
    return fired;
  }

  /** A row that cannot advance (corrupt recurrence) stops firing instead of waking the timer in a loop. */
  private drop(r: ReminderRow, e: unknown): void {
    log.warn('reminder cannot advance', { id: r.id, error: e instanceof Error ? e.name : 'unknown' });
    updateReminder(this.deps.db, r.id, { nextFireAt: null, updatedAt: this.deps.now() });
  }

  private deliver(a: AlertSpec, r: ReminderRow): void {
    try {
      this.deps.deliver(a, r);
    } catch (e) {
      log.warn('reminder delivery failed', { id: r.id, error: e instanceof Error ? e.name : 'unknown' });
    }
  }

  private arm(now: number): void {
    this.disarm();
    const next = nextFireAt(this.deps.db);
    if (next === null) return;
    this.timer = this.setTimer(() => {
      this.timer = null;
      this.run();
    }, Math.min(Math.max(0, next - now), MAX_TIMER_MS));
  }

  private disarm(): void {
    if (this.timer !== null) this.clearTimer(this.timer);
    this.timer = null;
  }
}
