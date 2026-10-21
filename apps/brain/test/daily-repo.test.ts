import { join } from 'node:path';
import type { Recap } from '@ifa/protocol';
import { afterEach, describe, expect, it } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import { newReminder } from '../src/daily/reminders.js';
import {
  RETENTION_MS,
  deleteTask,
  dueReminders,
  endSession,
  getRecap,
  getReminder,
  getTask,
  heldNotices,
  insertNotice,
  insertRecap,
  insertReminder,
  insertRule,
  insertTask,
  lastRecap,
  lastSession,
  listReminders,
  listRules,
  listTasks,
  nextFireAt,
  activeReminderForTask,
  purgeExpired,
  restoreReminder,
  restoreTask,
  startSession,
  updateReminder,
  updateTask,
} from '../src/daily/repo.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const TZ = 'Europe/Paris';
const DAY = 86_400_000;
const T0 = Date.parse('2026-10-22T08:00:00Z');

let db: Db;
const fresh = () => (db = openDatabase(join(tmp(), 'ifa.db'), KEY_A));
afterEach(() => db?.close());

const reminder = (id: string, at: number, now = T0) =>
  insertReminder(db, newReminder({ id, title: `Reminder ${id}`, at, prealertMin: 0, channel: 'bubble', createdBy: 'agent' }, now, TZ));

const recap = (id: string, createdAt: number): Recap => ({
  id,
  createdAt,
  since: createdAt - DAY,
  until: createdAt,
  entries: [],
  spoken: 'Rien de neuf.',
  sources: [],
});

describe('daily repo', () => {
  it('reminders_round_trip_and_due_order', () => {
    fresh();
    reminder('b', T0 + 2 * DAY);
    const a = reminder('a', T0 + DAY);
    expect(getReminder(db, 'a')).toEqual(a);
    expect(nextFireAt(db)).toBe(T0 + DAY);
    expect(dueReminders(db, T0 + DAY).map((r) => r.id)).toEqual(['a']);
    updateReminder(db, 'b', { state: 'ringing', nextFireAt: T0 + 3 * DAY });
    expect(listReminders(db, 'active', 10).map((r) => r.id)).toEqual(['b', 'a']);
    updateReminder(db, 'a', { state: 'done', nextFireAt: null });
    expect(listReminders(db, 'done', 10).map((r) => r.id)).toEqual(['a']);
    expect(nextFireAt(db)).toBe(T0 + 3 * DAY);
    expect(updateReminder(db, 'nope', { state: 'done' })).toBe(false);
  });

  it('stored_text_has_no_control_characters', () => {
    fresh();
    insertReminder(
      db,
      newReminder({ id: 'x', title: 'Call\n\u202eBob\t now\u0007', at: T0 + DAY, prealertMin: 0, channel: 'bubble', createdBy: 'user' }, T0, TZ),
    );
    expect(getReminder(db, 'x')!.title).toBe('Call Bob now');
    const t = insertTask(db, { title: 'Pay\r\nrent', notes: 'line 1\nline 2', createdBy: 'user' }, T0);
    expect(t).toMatchObject({ title: 'Pay rent', notes: 'line 1 line 2' });
    updateTask(db, t.id, { title: 'Pay\u2028rent', notes: 'a\u0000b' }, T0);
    expect(getTask(db, t.id)).toMatchObject({ title: 'Pay rent', notes: 'a b' });
    // Invisible format characters go too; the emoji joiner stays.
    updateTask(db, t.id, { title: 'Pay\u200b rent \u{1F469}\u200d\u{1F4BB}\ufeff' }, T0);
    expect(getTask(db, t.id)!.title).toBe('Pay rent \u{1F469}\u200d\u{1F4BB}');
    insertNotice(db, {
      id: 'n',
      source: 'mail',
      at: T0,
      importance: 'important',
      title: 'Hi\nthere',
      body: 'x\ny',
      sender: 'Ann\n',
      speechUnsafe: true,
      routed: 'held',
      recapId: null,
    });
    expect(heldNotices(db, T0)[0]).toMatchObject({ title: 'Hi there', body: 'x y', sender: 'Ann' });
  });

  it('tasks_lifecycle', () => {
    fresh();
    const late = insertTask(db, { title: 'Undated', createdBy: 'user' }, T0);
    const soon = insertTask(db, { title: 'Soon', dueAt: T0 + DAY, createdBy: 'agent', speechUnsafe: true }, T0 + 1);
    expect(listTasks(db, 'open', 10).map((t) => t.id)).toEqual([soon.id, late.id]);
    expect(soon.speechUnsafe).toBe(true);
    expect(updateTask(db, soon.id, { status: 'done' }, T0 + 5)).toBe(true);
    expect(getTask(db, soon.id)).toMatchObject({ status: 'done', doneAt: T0 + 5 });
    updateTask(db, soon.id, { status: 'open' }, T0 + 6);
    expect(getTask(db, soon.id)!.doneAt).toBeNull();
    expect(deleteTask(db, late.id, T0 + 7)).toBe(true);
    expect(deleteTask(db, late.id, T0 + 8)).toBe(false);
    expect(updateTask(db, late.id, { title: 'back' }, T0 + 9)).toBe(false);
    expect(listTasks(db, 'all', 10).map((t) => t.id)).toEqual([soon.id]);
    expect(restoreTask(db, soon.id, 'open', T0 + 10)).toBe(false);
    expect(restoreTask(db, late.id, 'done', T0 + 10)).toBe(true);
    expect(getTask(db, late.id)).toMatchObject({ status: 'done', updatedAt: T0 + 10 });
  });

  it('restore_reminder_only_when_unchanged_since', () => {
    fresh();
    const before = insertReminder(db, newReminder({ id: 'r1', title: 'Call', at: T0 + DAY, prealertMin: 0, channel: 'voice', createdBy: 'user' }, T0, TZ));
    updateReminder(db, 'r1', { state: 'cancelled', nextFireAt: null, updatedAt: T0 + 1 });
    // A newer write (a ring, a follow-up) moved updated_at: the undo is refused and the newer row stays.
    updateReminder(db, 'r1', { updatedAt: T0 + 2 });
    expect(restoreReminder(db, before, T0 + 1, T0 + 3)).toBe(false);
    expect(getReminder(db, 'r1')).toMatchObject({ state: 'cancelled', updatedAt: T0 + 2 });
    expect(restoreReminder(db, before, T0 + 2, T0 + 3)).toBe(true);
    expect(getReminder(db, 'r1')).toMatchObject({ state: 'scheduled', nextFireAt: before.nextFireAt, updatedAt: T0 + 3 });
    expect(restoreReminder(db, { ...before, id: 'nope' }, T0, T0)).toBe(false);
  });

  it('active_reminder_for_task', () => {
    fresh();
    const t = insertTask(db, { title: 'Rent', createdBy: 'user' }, T0);
    expect(activeReminderForTask(db, t.id)).toBeNull();
    insertReminder(db, newReminder({ id: 'r1', title: 'Rent', at: T0 + DAY, prealertMin: 0, channel: 'voice', createdBy: 'user', taskId: t.id }, T0, TZ));
    expect(activeReminderForTask(db, t.id)?.id).toBe('r1');
    updateReminder(db, 'r1', { state: 'done', nextFireAt: null });
    expect(activeReminderForTask(db, t.id)).toBeNull();
  });

  it('speech_unsafe_is_sticky_on_update', () => {
    fresh();
    const t = insertTask(db, { title: 'Clean', createdBy: 'user' }, T0);
    updateTask(db, t.id, { title: 'Renamed by a tainted turn', speechUnsafe: true }, T0 + 1);
    expect(getTask(db, t.id)!.speechUnsafe).toBe(true);
    updateTask(db, t.id, { title: 'Again', speechUnsafe: false }, T0 + 2);
    expect(getTask(db, t.id)!.speechUnsafe).toBe(true);
    const r = insertReminder(db, newReminder({ id: 'r1', title: 'Call', at: T0 + DAY, prealertMin: 0, channel: 'voice', createdBy: 'user' }, T0, TZ));
    updateReminder(db, r.id, { title: 'Renamed', speechUnsafe: true });
    updateReminder(db, r.id, { speechUnsafe: false });
    expect(getReminder(db, r.id)!.speechUnsafe).toBe(true);
  });

  it('notices_rules_recaps_sessions', () => {
    fresh();
    const base = { source: 'mail', importance: 'normal' as const, title: 't', body: null, sender: null, speechUnsafe: true, recapId: null };
    insertNotice(db, { ...base, id: 'old', at: T0 - DAY, routed: 'held' });
    insertNotice(db, { ...base, id: 'voice', at: T0, routed: 'voice' });
    insertNotice(db, { ...base, id: 'held', at: T0, routed: 'held' });
    expect(heldNotices(db, T0).map((n) => n.id)).toEqual(['held']);

    const id = insertRule(db, { kind: 'mute', source: 'mail', senderKey: 'a@b', category: null, createdAt: T0, origin: 'feedback' });
    expect(listRules(db)).toEqual([{ id, kind: 'mute', source: 'mail', senderKey: 'a@b', category: null, createdAt: T0, origin: 'feedback' }]);

    expect(lastRecap(db)).toBeNull();
    insertRecap(db, recap('r1', T0));
    insertRecap(db, recap('r2', T0 + 1));
    expect(lastRecap(db)!.id).toBe('r2');
    expect(getRecap(db, 'r1')).toEqual(recap('r1', T0));
    expect(getRecap(db, 'nope')).toBeNull();

    expect(lastSession(db)).toBeNull();
    const s = startSession(db, T0, 'wake');
    endSession(db, s, T0 + 10);
    endSession(db, s, T0 + 20);
    expect(lastSession(db)).toEqual({ id: s, startedAt: T0, reason: 'wake', endedAt: T0 + 10 });
  });

  it('purge_removes_old_done_and_recaps', () => {
    fresh();
    const now = T0 + 40 * DAY;
    const old = now - RETENTION_MS - 1;
    reminder('done-old', T0 + DAY);
    updateReminder(db, 'done-old', { state: 'done', nextFireAt: null, updatedAt: old });
    reminder('done-new', T0 + DAY);
    updateReminder(db, 'done-new', { state: 'cancelled', nextFireAt: null, updatedAt: now - DAY });
    reminder('active-old', T0 + DAY);
    updateReminder(db, 'active-old', { updatedAt: old });
    const t1 = insertTask(db, { title: 'old done', createdBy: 'user' }, T0);
    updateTask(db, t1.id, { status: 'done' }, old);
    const t2 = insertTask(db, { title: 'old deleted', createdBy: 'user' }, T0);
    deleteTask(db, t2.id, old);
    const t3 = insertTask(db, { title: 'old open', createdBy: 'user' }, old);
    insertRecap(db, recap('old', old));
    insertRecap(db, recap('new', now - DAY));
    insertNotice(db, { id: 'n', source: 'mail', at: old, importance: 'normal', title: 't', body: null, sender: null, speechUnsafe: true, routed: 'held', recapId: null });

    purgeExpired(db, now);

    expect(listReminders(db, 'all', 10).map((r) => r.id).sort()).toEqual(['active-old', 'done-new']);
    expect([getTask(db, t1.id), getTask(db, t2.id), getTask(db, t3.id)?.id]).toEqual([null, null, t3.id]);
    expect([getRecap(db, 'old'), getRecap(db, 'new')?.id]).toEqual([null, 'new']);
    expect(heldNotices(db, 0)).toEqual([]);
  });

  it('migration_creates_daily_tables', () => {
    fresh();
    const tables = (db.raw.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").all() as { name: string }[]).map((t) => t.name);
    expect(tables).toEqual(expect.arrayContaining(['reminders', 'tasks', 'notices', 'rules', 'recaps', 'sessions']));
    const idx = db.raw.prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'reminders'").all();
    expect(idx).toContainEqual({ name: 'reminders_next_fire_at_idx' });
  });
});
