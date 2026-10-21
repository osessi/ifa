import { join } from 'node:path';
import type { Recurrence } from '@ifa/protocol';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import { DEFAULT_REMINDER_CFG, newReminder, type AlertSpec, type NewReminder, type ReminderCfg } from '../src/daily/reminders.js';
import { getReminder, insertReminder, listReminders } from '../src/daily/repo.js';
import { MAX_TIMER_MS, Scheduler } from '../src/daily/scheduler.js';
import { epochToLocal, localToEpoch } from '../src/daily/time.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const PARIS = 'Europe/Paris';
const MIN = 60_000;
const HOUR = 60 * MIN;
const at = (local: string) => localToEpoch(local, PARIS);

let open: Db[] = [];
afterEach(() => {
  vi.useRealTimers();
  for (const db of open.splice(0)) db.close();
});

function setup(nowLocal: string, cfgOver: Partial<ReminderCfg> = {}, timers: Pick<Partial<ConstructorParameters<typeof Scheduler>[0]>, 'setTimer' | 'clearTimer'> = {}) {
  vi.useFakeTimers({ now: at(nowLocal) });
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  open.push(db);
  const alerts: AlertSpec[] = [];
  const cfg = { ...DEFAULT_REMINDER_CFG, ...cfgOver };
  const make = () =>
    new Scheduler({ db, now: () => Date.now(), timeZone: () => PARIS, cfg: () => cfg, deliver: (a) => alerts.push(a), ...timers });
  const s = make();
  s.start();
  let n = 0;
  const add = (over: Partial<NewReminder> & { at: number }) => {
    const id = `r${++n}`;
    insertReminder(
      db,
      newReminder({ id, title: 'Call the accountant', prealertMin: 5, channel: 'both', createdBy: 'user', ...over }, Date.now(), PARIS),
    );
    s.reconcile();
    return id;
  };
  const types = () => alerts.map((a) => a.type);
  return { db, s, alerts, add, types, make };
}

describe('Scheduler', () => {
  it('prealert_then_ring_then_followups', () => {
    const { s, alerts, add, types } = setup('2026-10-22T14:40');
    const id = add({ at: at('2026-10-22T15:00') });
    vi.advanceTimersByTime(15 * MIN - 1);
    expect(alerts).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(types()).toEqual(['prealert']);
    vi.advanceTimersByTime(5 * MIN);
    expect(types()).toEqual(['prealert', 'reminder']);
    expect(alerts[1]).toEqual({ type: 'reminder', reminderId: id, at: at('2026-10-22T15:00'), late: false, superseded: false });
    vi.advanceTimersByTime(10 * MIN);
    vi.advanceTimersByTime(10 * MIN);
    expect(types()).toEqual(['prealert', 'reminder', 'followup', 'followup']);
    s.act(id, { action: 'done' });
    vi.advanceTimersByTime(24 * HOUR);
    expect(alerts).toHaveLength(4);
  });

  it('followups_have_no_limit_by_default', () => {
    const { alerts, add } = setup('2026-10-22T14:40');
    add({ at: at('2026-10-22T15:00') });
    vi.advanceTimersByTime(20 * MIN + 10 * HOUR);
    expect(alerts.filter((a) => a.type === 'followup')).toHaveLength(60);
  });

  it('short_notice_skips_prealert', () => {
    const { types, add } = setup('2026-10-22T14:57');
    add({ at: at('2026-10-22T15:00') });
    vi.advanceTimersByTime(3 * MIN);
    expect(types()).toEqual(['reminder']);
  });

  it('wake_rings_once_marked_late', () => {
    const { s, alerts, add } = setup('2026-10-22T12:00');
    const id = add({ at: at('2026-10-22T13:00') });
    s.pause('sleep');
    vi.advanceTimersByTime(3 * HOUR);
    expect(alerts).toEqual([]);
    s.resume('sleep');
    expect(alerts).toEqual([{ type: 'reminder', reminderId: id, at: at('2026-10-22T13:00'), late: true, superseded: false }]);
    vi.advanceTimersByTime(10 * MIN - 1);
    expect(alerts).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(alerts.map((a) => a.type)).toEqual(['reminder', 'followup']);
  });

  it('locked_pauses_followups_without_accumulating', () => {
    const { s, alerts, add } = setup('2026-10-22T14:59');
    add({ at: at('2026-10-22T15:00') });
    vi.advanceTimersByTime(MIN);
    s.pause('lock');
    vi.advanceTimersByTime(2 * HOUR);
    s.resume('lock');
    expect(alerts.map((a) => a.type)).toEqual(['reminder', 'followup']);
  });

  it('recurring_missed_collapses_to_latest', () => {
    const { db, s, alerts, add, make } = setup('2026-10-21T20:00');
    const daily: Recurrence = { freq: 'daily', interval: 1 };
    const id = add({ at: at('2026-10-22T08:00'), recurrence: daily });
    s.stop(); // brain down for three days
    vi.setSystemTime(at('2026-10-25T09:00'));
    const s2 = make();
    s2.start();
    expect(alerts).toEqual([{ type: 'reminder', reminderId: id, at: at('2026-10-25T08:00'), late: true, superseded: false }]);
    s2.act(id, { action: 'done' });
    expect(epochToLocal(getReminder(db, id)!.dueAt, PARIS)).toBe('2026-10-26T08:00');
  });

  it('max_repeats_goes_silent', () => {
    const { db, alerts, add } = setup('2026-10-22T14:59', { maxRepeats: 2 });
    const id = add({ at: at('2026-10-22T15:00') });
    vi.advanceTimersByTime(MIN + 5 * HOUR);
    expect(alerts.map((a) => a.type)).toEqual(['reminder', 'followup', 'followup']);
    expect(getReminder(db, id)).toMatchObject({ state: 'ringing', nextFireAt: null, repeats: 2 });
  });

  it('clock_backwards_does_not_refire', () => {
    const { s, alerts, add } = setup('2026-10-22T09:59');
    add({ at: at('2026-10-22T10:00') });
    vi.advanceTimersByTime(MIN);
    expect(alerts).toHaveLength(1);
    vi.setSystemTime(at('2026-10-22T09:30'));
    s.reconcile();
    vi.advanceTimersByTime(30 * MIN);
    expect(alerts).toHaveLength(1);
  });

  it('single_timer_armed', () => {
    const live = new Set<unknown>();
    const delays: number[] = [];
    const setTimer = ((fn: () => void, ms: number) => {
      delays.push(ms);
      const h = setTimeout(() => {
        live.delete(h);
        fn();
      }, ms);
      live.add(h);
      return h;
    }) as unknown as typeof setTimeout;
    const clearTimer = ((h: ReturnType<typeof setTimeout>) => {
      live.delete(h);
      clearTimeout(h);
    }) as typeof clearTimeout;
    const { add } = setup('2026-10-22T10:00', {}, { setTimer, clearTimer });
    for (const local of ['2026-10-22T11:00', '2026-10-25T09:00', '2026-10-22T10:30', '2026-11-30T10:00', '2026-10-22T10:20']) {
      add({ at: at(local) });
      expect(live.size).toBe(1);
    }
    vi.advanceTimersByTime(3 * 24 * HOUR);
    expect(live.size).toBe(1);
    expect(delays.length).toBeGreaterThan(5);
    expect(Math.max(...delays)).toBeLessThanOrEqual(MAX_TIMER_MS);
  });

  it('restart_resumes_from_db', () => {
    const { db, s, alerts, add, make } = setup('2026-10-22T14:59');
    const id = add({ at: at('2026-10-22T15:00') });
    vi.advanceTimersByTime(MIN);
    const before = getReminder(db, id)!;
    expect(before.state).toBe('ringing');
    s.stop();
    alerts.length = 0;
    make().start();
    expect(alerts).toEqual([{ type: 'reminder', reminderId: id, at: before.dueAt, late: false, superseded: true }]);
    expect(getReminder(db, id)!.nextFireAt).toBe(before.nextFireAt);
    vi.advanceTimersByTime(10 * MIN);
    expect(alerts.map((a) => a.type)).toEqual(['reminder', 'followup']);
  });

  it('restart_with_a_due_followup_does_not_duplicate', () => {
    const { s, alerts, add, make } = setup('2026-10-22T14:59');
    add({ at: at('2026-10-22T15:00') });
    vi.advanceTimersByTime(MIN);
    s.stop();
    vi.setSystemTime(at('2026-10-22T16:00'));
    alerts.length = 0;
    make().start();
    expect(alerts.map((a) => [a.type, a.superseded])).toEqual([['followup', false]]);
  });

  it('audit_has_no_title', () => {
    const { db, s, add } = setup('2026-10-22T14:50');
    const id = add({ at: at('2026-10-22T15:00') });
    vi.advanceTimersByTime(10 * MIN);
    s.act(id, { action: 'snooze', minutes: 10 }, 'agent');
    const rows = db.raw.prepare("SELECT action, payload_json FROM audit_log WHERE action LIKE 'reminder.%' ORDER BY id").all() as {
      action: string;
      payload_json: string;
    }[];
    // Prealerts and follow-ups are not audited: only the ring, actions and missed occurrences.
    expect(rows.map((r) => r.action)).toEqual(['reminder.created', 'reminder.fired', 'reminder.acted']);
    expect(JSON.parse(rows[0]!.payload_json)).toEqual({ id, dueAt: at('2026-10-22T15:00'), recurrence: false, createdBy: 'user' });
    expect(JSON.parse(rows[1]!.payload_json)).toEqual({ id, type: 'reminder', late: false });
    expect(JSON.parse(rows[2]!.payload_json)).toEqual({ id, action: 'snooze' });
    const actor = db.raw.prepare("SELECT actor FROM audit_log WHERE action = 'reminder.acted'").get();
    expect(actor).toEqual({ actor: 'agent' });
    for (const r of rows) expect(r.payload_json).not.toContain('accountant');
  });

  it('corrupt_recurrence_stops_instead_of_looping', () => {
    const { db, s, alerts, add } = setup('2026-10-22T14:59');
    const id = add({ at: at('2026-10-22T15:00'), recurrence: { freq: 'daily', interval: 1 }, prealertMin: 0 });
    db.raw.prepare('UPDATE reminders SET recurrence_json = ?, due_at = ? WHERE id = ?').run('{"freq":"daily","interval":0}', at('2026-10-20T15:00'), id);
    const stderr = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    vi.advanceTimersByTime(MIN);
    s.reconcile();
    expect(alerts).toEqual([]);
    expect(getReminder(db, id)).toMatchObject({ nextFireAt: null, state: 'cancelled' });
    expect(stderr).toHaveBeenCalledTimes(1);
    expect(String(stderr.mock.calls[0]?.[0])).toContain('reminder disabled');
    stderr.mockRestore();
  });

  it('wake_while_locked_stays_paused', () => {
    const { s, alerts, add } = setup('2026-10-22T12:00');
    add({ at: at('2026-10-22T13:00') });
    s.pause('sleep');
    s.pause('lock');
    vi.advanceTimersByTime(3 * HOUR);
    s.resume('sleep');
    expect(alerts).toEqual([]);
    s.resume('lock');
    expect(alerts.map((a) => [a.type, a.late])).toEqual([['reminder', true]]);
  });

  it('rollover_keeps_the_missed_occurrence_in_the_list', () => {
    const { db, alerts, add } = setup('2026-10-21T20:00', {}, {});
    const id = add({ at: at('2026-10-22T08:00'), recurrence: { freq: 'daily', interval: 1 }, prealertMin: 0 });
    vi.advanceTimersByTime(at('2026-10-23T08:00') - Date.now());
    const rings = alerts.filter((a) => a.type === 'reminder');
    expect(rings.map((a) => [epochToLocal(a.at, PARIS), a.superseded])).toEqual([
      ['2026-10-22T08:00', false],
      ['2026-10-23T08:00', true],
    ]);
    const active = listReminders(db, 'active', 10);
    expect(active.map((r) => [r.id === id, r.state])).toEqual([
      [true, 'ringing'],
      [false, 'missed'],
    ]);
    const audit = (db.raw.prepare("SELECT action, payload_json FROM audit_log WHERE action = 'reminder.missed'").all() as { payload_json: string }[]);
    expect(audit.map((r) => JSON.parse(r.payload_json))).toEqual([{ id, missedId: active[1]!.id }]);
  });

  it('timer_callback_never_throws_and_rearms', () => {
    vi.useFakeTimers({ now: at('2026-10-22T14:59') });
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    open.push(db);
    let broken = false;
    const s = new Scheduler({
      db,
      now: () => Date.now(),
      timeZone: () => PARIS,
      cfg: () => {
        if (broken) throw new Error('boom');
        return DEFAULT_REMINDER_CFG;
      },
      deliver: () => {},
    });
    s.start();
    insertReminder(db, newReminder({ id: 'r', title: 't', at: at('2026-10-22T15:00'), prealertMin: 0, channel: 'bubble', createdBy: 'user' }, Date.now(), PARIS));
    s.reconcile();
    broken = true;
    const stderr = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    expect(() => vi.advanceTimersByTime(MIN)).not.toThrow();
    expect(vi.getTimerCount()).toBe(1);
    expect(String(stderr.mock.calls[0]?.[0])).toContain('reconcile failed');
    stderr.mockRestore();
  });

  it('act_on_unknown_or_finished_returns_null', () => {
    const { s, add } = setup('2026-10-22T10:00');
    const id = add({ at: at('2026-10-22T15:00') });
    expect(s.act('nope', { action: 'done' })).toBeNull();
    expect(s.act(id, { action: 'cancel' })?.state).toBe('cancelled');
    expect(s.act(id, { action: 'done' })).toBeNull();
  });
});
