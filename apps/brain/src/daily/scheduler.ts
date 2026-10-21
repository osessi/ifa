import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { log } from '../log.js';
import {
  act as applyAction,
  advance,
  isActionable,
  rezone,
  type AlertSpec,
  type ReminderAction,
  type ReminderCfg,
  type ReminderRow,
} from './reminders.js';
import {
  disableReminder,
  dueReminders,
  getReminder,
  listReminders,
  nextFireAt,
  rezoneCandidates,
  storeReminder,
  updateReminder,
} from './repo.js';

/** The timer never waits longer, so a wall-clock drift or a zone change is caught within this delay. */
export const MAX_TIMER_MS = 6 * 3_600_000;

export interface SchedulerDeps {
  db: Db;
  now: () => number;
  timeZone: () => string;
  cfg: () => ReminderCfg;
  deliver: (a: AlertSpec, r: ReminderRow) => void;
  /** Other timed work on the same timer (automations): its next time, and what to do when the timer fires. */
  extra?: { nextAt(): number | null; due(now: number): void };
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
  /** Sleep and lock pause independently: waking while still locked stays paused. */
  private readonly pausedBy = new Set<'sleep' | 'lock'>();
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
  pause(reason: 'sleep' | 'lock'): void {
    this.pausedBy.add(reason);
    this.disarm();
  }

  /** Lifts one pause reason; reconciles once none is left. */
  resume(reason: 'sleep' | 'lock'): void {
    this.pausedBy.delete(reason);
    this.run();
  }

  stop(): void {
    this.running = false;
    this.disarm();
  }

  /** Applies an owner or agent action; null if the reminder is unknown or already finished. */
  act(id: string, action: ReminderAction, by: 'user' | 'agent' = 'user'): ReminderRow | null {
    const { db } = this.deps;
    const row = getReminder(db, id);
    if (!row || !isActionable(row.state)) return null;
    const next = applyAction(row, action, this.deps.now(), this.deps.cfg(), this.deps.timeZone());
    db.raw.transaction(() => {
      updateReminder(db, id, next);
      appendAudit(db, { actor: by, action: 'reminder.acted', payload: { id, action: action.action } });
    })();
    this.run();
    return next;
  }

  /** Ids delivered by this pass. Never throws: the timer callback calls it. */
  private run(): Set<string> {
    const fired = new Set<string>();
    if (!this.running || this.pausedBy.size > 0) return fired;
    const now = this.deps.now();
    try {
      for (const [a, r] of this.advanceDue(now)) {
        fired.add(r.id);
        this.deliver(a, r);
      }
    } catch (e) {
      log.error('reminder reconcile failed', { error: e instanceof Error ? e.name : 'unknown' });
    }
    try {
      this.deps.extra?.due(now);
    } catch (e) {
      log.error('timed work failed', { error: e instanceof Error ? e.name : 'unknown' });
    } finally {
      this.arm(now);
    }
    return fired;
  }

  /** One transaction: zone follow-up, then `advance` for every due row; returns the alerts to deliver. */
  private advanceDue(now: number): [AlertSpec, ReminderRow][] {
    const { db } = this.deps;
    const tz = this.deps.timeZone();
    const cfg = this.deps.cfg();
    const out: [AlertSpec, ReminderRow][] = [];
    db.raw.transaction(() => {
      for (const r of rezoneCandidates(db, tz)) {
        try {
          updateReminder(db, r.id, rezone(r, now, tz));
        } catch (e) {
          disableReminder(db, r.id, now, e instanceof Error ? e.name : 'unknown');
        }
      }
      for (const r of dueReminders(db, now)) {
        let step: ReturnType<typeof advance>;
        try {
          step = advance(r, now, cfg, tz);
        } catch (e) {
          disableReminder(db, r.id, now, e instanceof Error ? e.name : 'unknown');
          continue;
        }
        updateReminder(db, r.id, step.row);
        if (step.missed) {
          storeReminder(db, step.missed);
          appendAudit(db, { actor: 'system', action: 'reminder.missed', payload: { id: r.id, missedId: step.missed.id } });
        }
        if (!step.fire) continue;
        // Only the ring is audited; prealerts and follow-ups would flood the chain.
        if (step.fire.type === 'reminder') {
          appendAudit(db, {
            actor: 'system',
            action: 'reminder.fired',
            payload: { id: r.id, type: step.fire.type, late: step.fire.late },
          });
        }
        out.push([step.fire, step.row]);
      }
    })();
    return out;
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
    if (!this.running || this.pausedBy.size > 0) return;
    let delay = MAX_TIMER_MS;
    try {
      const times = [nextFireAt(this.deps.db), this.deps.extra?.nextAt() ?? null].filter((t): t is number => t !== null);
      if (times.length === 0) return;
      const next = Math.min(...times);
      delay = Math.min(Math.max(0, next - now), MAX_TIMER_MS);
    } catch (e) {
      // Retry later rather than never firing again.
      log.error('reminder timer failed', { error: e instanceof Error ? e.name : 'unknown' });
    }
    this.timer = this.setTimer(() => {
      this.timer = null;
      this.run();
    }, delay);
  }

  private disarm(): void {
    if (this.timer !== null) this.clearTimer(this.timer);
    this.timer = null;
  }
}
