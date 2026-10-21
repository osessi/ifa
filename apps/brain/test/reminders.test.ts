import type { Recurrence } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { DEFAULT_REMINDER_CFG, act, advance, newReminder, rezone, type NewReminder, type ReminderRow } from '../src/daily/reminders.js';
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

describe('reminder state machine', () => {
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
    expect(advance(r, at('2026-10-22T14:54'), cfg, PARIS)).toEqual({ row: r, fire: null });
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
