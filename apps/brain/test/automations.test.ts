import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { AutomationSchedule } from '@ifa/protocol';
import { MIN_INTERVAL_MS, latestRunAtOrBefore, nextRunAt, onDue, validateSchedule } from '../src/daily/automations.js';
import { getAutomation, insertAutomation } from '../src/daily/repo.js';
import { localToEpoch } from '../src/daily/time.js';
import { openDatabase } from '../src/db/open.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const PARIS = 'Europe/Paris';
const H = 3_600_000;
const at = (local: string, tz = PARIS) => localToEpoch(local, tz);
const daily = { freq: 'daily', interval: 1 } as const;
const auto = (schedule: AutomationSchedule, createdLocal = '2026-10-21T10:00', tz = PARIS) => ({ schedule, createdAt: at(createdLocal, tz) });
const cfg = { catchupMs: 3 * H, timeZone: PARIS };

describe('automation schedule', () => {
  it('daily_18h_next_run', () => {
    const a = auto({ times: ['18:00'], date: null, repeat: daily });
    expect(nextRunAt(a, at('2026-10-21T10:00'), PARIS)).toBe(at('2026-10-21T18:00'));
    expect(nextRunAt(a, at('2026-10-21T18:00'), PARIS)).toBe(at('2026-10-22T18:00'));
  });

  it('two_times_a_day_min_of_both', () => {
    const a = auto({ times: ['08:00', '18:00'], date: null, repeat: daily });
    expect(nextRunAt(a, at('2026-10-21T10:00'), PARIS)).toBe(at('2026-10-21T18:00'));
    expect(nextRunAt(a, at('2026-10-21T19:00'), PARIS)).toBe(at('2026-10-22T08:00'));
  });

  it('times_closer_than_15_min_too_frequent', () => {
    const now = new Date(at('2026-10-21T10:00'));
    expect(validateSchedule({ times: ['18:00', '18:10'], date: null, repeat: daily }, now, PARIS)).toEqual({ ok: false, code: 'too_frequent' });
    // Across midnight too.
    expect(validateSchedule({ times: ['00:05', '23:55'], date: null, repeat: daily }, now, PARIS)).toEqual({ ok: false, code: 'too_frequent' });
    expect(validateSchedule({ times: ['18:00', '18:15'], date: null, repeat: daily }, now, PARIS)).toEqual({ ok: true });
    expect(validateSchedule({ times: ['8:00'], date: null, repeat: daily }, now, PARIS)).toEqual({ ok: false, code: 'invalid' });
  });

  it('one_off_in_past_rejected', () => {
    const now = new Date(at('2026-10-21T10:00'));
    expect(validateSchedule({ times: ['09:00'], date: '2026-10-21', repeat: null }, now, PARIS)).toEqual({ ok: false, code: 'past' });
    expect(validateSchedule({ times: ['11:00'], date: '2026-10-21', repeat: null }, now, PARIS)).toEqual({ ok: true });
    expect(validateSchedule({ times: ['11:00'], date: '2036-10-21', repeat: null }, now, PARIS)).toEqual({ ok: false, code: 'too_far' });
    // A repeat whose last day is past has no run left.
    const ended = { ...daily, until: at('2026-10-20T00:00') };
    expect(validateSchedule({ times: ['11:00'], date: '2026-10-01', repeat: ended }, now, PARIS)).toEqual({ ok: false, code: 'past' });
    const a = auto({ times: ['11:00'], date: '2026-10-21', repeat: null });
    expect(nextRunAt(a, at('2026-10-21T10:00'), PARIS)).toBe(at('2026-10-21T11:00'));
    expect(nextRunAt(a, at('2026-10-21T11:00'), PARIS)).toBeNull();
  });

  it('missed_within_catchup_runs_once', () => {
    const a = auto({ times: ['18:00'], date: null, repeat: daily });
    const due = at('2026-10-21T18:00');
    expect(onDue(a, due, due + 1_000, cfg)).toBe('run');
    expect(onDue(a, due, at('2026-10-21T19:00'), cfg)).toBe('run');
    expect(onDue(a, due, due + 3 * H, cfg)).toBe('run');
  });

  it('missed_beyond_catchup_marked_missed', () => {
    const a = auto({ times: ['18:00'], date: null, repeat: daily });
    const due = at('2026-10-21T18:00');
    expect(onDue(a, due, at('2026-10-21T23:00'), cfg)).toBe('missed');
    expect(onDue(a, due, due + 3 * H + 1, cfg)).toBe('missed');
  });

  it('three_days_down_collapses_to_one', () => {
    const a = auto({ times: ['18:00'], date: null, repeat: daily });
    // Down from the 21st to the 24th at 19:00: only the 24th's run is considered, never three.
    const now = at('2026-10-24T19:00');
    const latest = latestRunAtOrBefore(a, now, PARIS);
    expect(latest).toBe(at('2026-10-24T18:00'));
    expect(onDue(a, latest!, now, cfg)).toBe('run');
    expect(latestRunAtOrBefore(a, at('2026-10-21T17:00'), PARIS)).toBeNull();
  });

  it('catchup_too_close_to_next_skipped', () => {
    const a = auto({ times: ['08:00', '09:00'], date: null, repeat: daily });
    const due = at('2026-10-21T08:00');
    // 08:50: running 08:00 now would come 10 min before the 09:00 run.
    expect(onDue(a, due, at('2026-10-21T08:50'), cfg)).toBe('missed');
    expect(onDue(a, due, at('2026-10-21T09:00') - MIN_INTERVAL_MS, cfg)).toBe('run');
  });

  it('recurring_follows_current_zone', () => {
    const a = auto({ times: ['18:00'], date: null, repeat: daily });
    const after = at('2026-10-21T10:00');
    expect(nextRunAt(a, after, 'Africa/Porto-Novo')).toBe(at('2026-10-21T18:00', 'Africa/Porto-Novo'));
    expect(nextRunAt(a, after, 'America/New_York')).toBe(at('2026-10-21T18:00', 'America/New_York'));
    // Across the end of summer time in Paris (25 October): still 18:00 on the wall clock.
    expect(nextRunAt(a, at('2026-10-25T10:00'), PARIS)).toBe(at('2026-10-25T18:00'));
  });
});

describe('event automations in the store', () => {
  it('event_automation_round_trips_without_a_schedule', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    try {
      const on = { kind: 'power', state: 'wake' } as const;
      const row = { id: 'e1', title: 't', instruction: 'i', schedule: null, on, tz: PARIS, state: 'active' as const, nextRunAt: null, createdAt: 1, updatedAt: 1, turnId: null, sends: null, deletedAt: null };
      insertAutomation(db, row);
      expect(getAutomation(db, 'e1')).toEqual(row);
      // No time to run at: the scheduler never picks it.
      expect(nextRunAt(row, at('2026-10-22T10:00'), PARIS)).toBeNull();
      expect(latestRunAtOrBefore(row, at('2026-10-22T10:00'), PARIS)).toBeNull();
    } finally {
      db.close();
    }
  });
});
