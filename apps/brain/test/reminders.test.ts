import type { Recurrence } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { DEFAULT_REMINDER_CFG, act, advance, newReminder, rezone, type AlertSpec, type NewReminder, type ReminderRow } from '../src/daily/reminders.js';
import { epochToLocal, localToEpoch } from '../src/daily/time.js';

const PARIS = 'Europe/Paris';
const NY = 'America/New_York';
const MIN = 60_000;
const cfg = DEFAULT_REMINDER_CFG;
const daily: Recurrence = { freq: 'daily', interval: 1 };
const at = (local: string, tz = PARIS) => localToEpoch(local, tz);

const input = (over: Partial<NewReminder>): NewReminder => ({
  id: 'r1',
  title: 'Call the accountant',
  at: at('2026-10-22T15:00'),
  prealertMin: 5,
  channel: 'both',
  createdBy: 'user',
  ...over,
});

/** Runs `advance` at `now` and expects an alert of `type`. */
function fireAt(r: ReminderRow, now: number, type: string, tz = PARIS): ReminderRow {
  const { row, fire } = advance(r, now, cfg, tz);
  expect(fire?.type).toBe(type);
  return row;
}

/** Advances at each fire instant up to `until`; collects alerts and missed-occurrence rows. */
function runUntil(r: ReminderRow, until: number, c = cfg, tz = PARIS) {
  const fires: AlertSpec[] = [];
  const missed: ReminderRow[] = [];
  while (r.nextFireAt !== null && r.nextFireAt <= until) {
    const step = advance(r, r.nextFireAt, c, tz);
    if (step.fire) fires.push(step.fire);
    if (step.missed) missed.push(step.missed);
    r = step.row;
  }
  return { row: r, fires, missed };
}

describe('reminder state machine', () => {
  it('undone_recurring_rolls_to_next_occurrence', () => {
    const r = newReminder(input({ at: at('2026-10-22T08:00'), recurrence: daily }), at('2026-10-21T20:00'), PARIS);
    const { row, fires, missed } = runUntil(r, at('2026-10-23T08:00'));
    expect(fires.slice(0, 2).map((f) => f.type)).toEqual(['prealert', 'reminder']);
    // Follow-ups every 10 min from 08:10 until the next prealert at 07:55, then one fresh cycle.
    expect(fires.filter((f) => f.type === 'followup')).toHaveLength(143);
    expect(fires.slice(-2)).toEqual([
      { type: 'prealert', reminderId: 'r1', at: at('2026-10-23T08:00'), late: false, superseded: true },
      { type: 'reminder', reminderId: 'r1', at: at('2026-10-23T08:00'), late: false, superseded: false },
    ]);
    expect(missed).toHaveLength(1);
    expect(missed[0]).toMatchObject({ state: 'missed', late: true, recurrence: null, nextFireAt: null, dueAt: at('2026-10-22T08:00') });
    expect(missed[0]!.id).not.toBe('r1');
    expect(row).toMatchObject({ id: 'r1', state: 'ringing', repeats: 0, dueAt: at('2026-10-23T08:00') });
  });

  it('silent_recurring_still_rings_next_occurrence', () => {
    const r = newReminder(input({ at: at('2026-10-22T08:00'), recurrence: daily, prealertMin: 0 }), at('2026-10-21T20:00'), PARIS);
    const silent = { ...cfg, maxRepeats: 0 };
    const { row, fires, missed } = runUntil(r, at('2026-10-24T08:00'), silent);
    expect(fires.map((f) => [f.type, epochToLocal(f.at, PARIS)])).toEqual([
      ['reminder', '2026-10-22T08:00'],
      ['reminder', '2026-10-23T08:00'],
      ['reminder', '2026-10-24T08:00'],
    ]);
    expect(missed).toHaveLength(2);
    expect(row.nextFireAt).toBe(at('2026-10-25T08:00'));
  });

  it('snoozed_recurring_survives_zone_change', () => {
    let r = newReminder(input({ at: at('2026-10-22T08:00'), recurrence: daily, prealertMin: 0 }), at('2026-10-21T20:00'), PARIS);
    r = fireAt(r, at('2026-10-22T08:00'), 'reminder');
    const snoozed = act(r, { action: 'snooze', minutes: 30 }, at('2026-10-22T08:05'), cfg, PARIS);
    const moved = rezone(snoozed, at('2026-10-22T08:06'), NY);
    expect(moved.dueAt).toBe(at('2026-10-22T08:35'));
    expect(moved.nextFireAt).toBe(at('2026-10-22T08:35'));
    // Not a candidate again on the next reconcile.
    expect(moved.tz).toBe(NY);
  });

  it('minutes_are_clamped_to_one', () => {
    const r = fireAt(newReminder(input({ prealertMin: 0 }), at('2026-10-22T10:00'), PARIS), at('2026-10-22T15:00'), 'reminder');
    expect(act(r, { action: 'snooze', minutes: 0 }, at('2026-10-22T15:01'), cfg, PARIS).dueAt).toBe(at('2026-10-22T15:02'));
    const ringing = advance(newReminder(input({ prealertMin: 0 }), at('2026-10-22T10:00'), PARIS), at('2026-10-22T15:00'), { ...cfg, repeatMin: 0 }, PARIS);
    expect(ringing.row.nextFireAt).toBe(at('2026-10-22T15:01'));
  });

  it('missed_row_can_be_acted_on', () => {
    const r = newReminder(input({ at: at('2026-10-22T08:00'), recurrence: daily, prealertMin: 0 }), at('2026-10-21T20:00'), PARIS);
    const { missed } = runUntil(r, at('2026-10-23T08:00'));
    expect(act(missed[0]!, { action: 'done' }, at('2026-10-23T09:00'), cfg, PARIS)).toMatchObject({ state: 'done', nextFireAt: null });
  });

  it('done_on_recurring_uses_scheduled_time', () => {
    let r = newReminder(input({ at: at('2026-10-22T08:00'), recurrence: daily }), at('2026-10-21T20:00'), PARIS);
    r = fireAt(r, at('2026-10-22T07:55'), 'prealert');
    r = fireAt(r, at('2026-10-22T08:00'), 'reminder');
    const done = act(r, { action: 'done' }, at('2026-10-22T08:40'), cfg, PARIS);
    expect(done.state).toBe('scheduled');
    expect(epochToLocal(done.dueAt, PARIS)).toBe('2026-10-23T08:00');
    expect(done.nextFireAt).toBe(at('2026-10-23T07:55'));
    expect(done.repeats).toBe(0);
  });

  it('done_on_one_off_finishes', () => {
    const r = newReminder(input({}), at('2026-10-22T10:00'), PARIS);
    expect(act(r, { action: 'done' }, at('2026-10-22T10:01'), cfg, PARIS)).toMatchObject({ state: 'done', nextFireAt: null });
  });

  it('snooze_reschedules_without_prealert', () => {
    let r = newReminder(input({}), at('2026-10-22T10:00'), PARIS);
    r = fireAt(r, at('2026-10-22T14:55'), 'prealert');
    r = fireAt(r, at('2026-10-22T15:00'), 'reminder');
    const s = act(r, { action: 'snooze', minutes: 30 }, at('2026-10-22T15:02'), cfg, PARIS);
    expect(s).toMatchObject({ state: 'scheduled', dueAt: at('2026-10-22T15:32'), nextFireAt: at('2026-10-22T15:32') });
    // Default snooze length from the config.
    expect(act(r, { action: 'snooze' }, at('2026-10-22T15:02'), cfg, PARIS).dueAt).toBe(at('2026-10-22T15:12'));
    fireAt(s, at('2026-10-22T15:32'), 'reminder');
  });

  it('cancel_and_reschedule', () => {
    const r = newReminder(input({}), at('2026-10-22T10:00'), PARIS);
    expect(act(r, { action: 'cancel' }, at('2026-10-22T10:01'), cfg, PARIS)).toMatchObject({ state: 'cancelled', nextFireAt: null });
    const moved = act(r, { action: 'reschedule', at: at('2026-10-23T09:00') }, at('2026-10-22T10:01'), cfg, PARIS);
    expect(moved).toMatchObject({ state: 'scheduled', dueAt: at('2026-10-23T09:00'), localTime: '2026-10-23T09:00' });
    expect(moved.nextFireAt).toBe(at('2026-10-23T08:55'));
  });

  it('not_due_does_nothing', () => {
    const r = newReminder(input({}), at('2026-10-22T10:00'), PARIS);
    expect(advance(r, at('2026-10-22T14:54'), cfg, PARIS)).toEqual({ row: r, fire: null, missed: null });
  });

  it('westward_zone_change_does_not_ring_same_local_date_twice', () => {
    let r = newReminder(input({ at: at('2026-10-22T08:00'), recurrence: daily, prealertMin: 0 }), at('2026-10-21T20:00'), PARIS);
    r = fireAt(r, at('2026-10-22T08:00'), 'reminder');
    // The owner flies west; 08:00 New York on the same date is still ahead, but that date already rang.
    const done = act(r, { action: 'done' }, at('2026-10-22T08:30'), cfg, NY);
    expect(epochToLocal(done.dueAt, NY)).toBe('2026-10-23T08:00');
  });

  it('recurring_follows_current_zone_before_it_rings', () => {
    const r = newReminder(input({ at: at('2026-10-23T08:00'), recurrence: daily }), at('2026-10-22T08:00'), PARIS);
    const moved = rezone(r, at('2026-10-22T09:00'), NY);
    expect(epochToLocal(moved.dueAt, NY)).toBe('2026-10-23T08:00');
    expect(moved.tz).toBe(NY);
    expect(moved.nextFireAt).toBe(moved.dueAt - 5 * MIN);
    // One-offs keep their absolute instant.
    const once = newReminder(input({}), at('2026-10-22T08:00'), PARIS);
    expect(rezone(once, at('2026-10-22T09:00'), NY)).toBe(once);
  });

  it('weekly_anchor_moves_to_first_listed_day', () => {
    // "One Tuesday in two at 09:00", asked on Wednesday 2026-10-21: first is next Tuesday, not in 13 days.
    const r = newReminder(
      input({ at: at('2026-10-21T09:00'), recurrence: { freq: 'weekly', interval: 2, byWeekday: ['tu'] } }),
      at('2026-10-21T08:00'),
      PARIS,
    );
    expect(r.localTime).toBe('2026-10-27T09:00');
    expect(r.dueAt).toBe(at('2026-10-27T09:00'));
    const rung = fireAt(fireAt(r, at('2026-10-27T08:55'), 'prealert'), at('2026-10-27T09:00'), 'reminder');
    expect(epochToLocal(act(rung, { action: 'done' }, at('2026-10-27T09:05'), cfg, PARIS).dueAt, PARIS)).toBe('2026-11-10T09:00');
  });

  it('invalid_recurrence_is_rejected', () => {
    for (const recurrence of [{ freq: 'daily', interval: 0 }, { freq: 'weekly', interval: 1, byWeekday: [] }, { freq: 'weekly', interval: 1 }]) {
      expect(() => newReminder(input({ recurrence: recurrence as Recurrence }), at('2026-10-22T10:00'), PARIS)).toThrow();
    }
    expect(() =>
      newReminder(input({ recurrence: { ...daily, until: at('2026-10-21T00:00') } }), at('2026-10-20T10:00'), PARIS),
    ).toThrow(RangeError);
  });
});
