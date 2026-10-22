import { randomUUID } from 'node:crypto';
import { automationScheduleSchema, eventConditionSchema, recurrenceSchema, type AutomationRunStatus, type AutomationSchedule, type EventCondition, type Recap, type ReminderChannel, type ReminderState } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { log } from '../log.js';
import type { ReminderRow } from './reminders.js';

// Typed access to the daily tables. Text from the owner, the agent or other apps is cleaned before it is stored.

const DAY = 86_400_000;
export const RETENTION_MS = 30 * DAY;

/**
 * Control and format characters (line breaks, bidi overrides, zero-width marks) become one space, so stored text
 * renders on one plain line; the zero-width joiner stays because emoji sequences need it.
 */
export function cleanText(s: string): string {
  return s
    .replace(/(?:(?!\u200d)[\p{Cc}\p{Cf}\u2028\u2029])+/gu, ' ')
    .replace(/ {2,}/g, ' ')
    .trim();
}
const cleanOrNull = (s: string | null | undefined) => (s == null ? null : cleanText(s));

const ACTIVE_SQL = "state IN ('scheduled', 'prealerted', 'ringing')";
const b = (v: boolean) => (v ? 1 : 0);

// --- Reminders ---------------------------------------------------------------

interface ReminderDbRow {
  id: string;
  title: string;
  created_at: number;
  updated_at: number;
  due_at: number;
  local_time: string;
  tz: string;
  recurrence_json: string | null;
  prealert_min: number;
  channel: string;
  state: string;
  repeats: number;
  next_fire_at: number | null;
  late: number;
  speech_unsafe: number;
  created_by: string;
  turn_id: string | null;
  task_id: string | null;
  last_fired_date: string | null;
}

const toReminder = (r: ReminderDbRow): ReminderRow => ({
  id: r.id,
  title: r.title,
  createdAt: r.created_at,
  updatedAt: r.updated_at,
  dueAt: r.due_at,
  localTime: r.local_time,
  tz: r.tz,
  // Throws on a corrupt recurrence (see `reminderRows`).
  recurrence: r.recurrence_json === null ? null : recurrenceSchema.parse(JSON.parse(r.recurrence_json)),
  prealertMin: r.prealert_min,
  channel: r.channel as ReminderChannel,
  state: r.state as ReminderState,
  repeats: r.repeats,
  nextFireAt: r.next_fire_at,
  late: r.late !== 0,
  speechUnsafe: r.speech_unsafe !== 0,
  createdBy: r.created_by as ReminderRow['createdBy'],
  turnId: r.turn_id,
  taskId: r.task_id,
  lastFiredDate: r.last_fired_date,
});

const REMINDER_COLUMNS = [
  'id', 'title', 'created_at', 'updated_at', 'due_at', 'local_time', 'tz', 'recurrence_json', 'prealert_min', 'channel',
  'state', 'repeats', 'next_fire_at', 'late', 'speech_unsafe', 'created_by', 'turn_id', 'task_id', 'last_fired_date',
] as const;

const reminderValues = (r: ReminderRow): unknown[] => [
  r.id, cleanText(r.title), r.createdAt, r.updatedAt, r.dueAt, r.localTime, r.tz,
  r.recurrence ? JSON.stringify(r.recurrence) : null, r.prealertMin, r.channel, r.state, r.repeats, r.nextFireAt,
  b(r.late), b(r.speechUnsafe), r.createdBy, r.turnId, r.taskId, r.lastFiredDate,
];

/**
 * Stops a row that cannot be read or advanced: cancelled, never fires again, and its unreadable recurrence is
 * cleared so the row reads (and warns) only once.
 */
export function disableReminder(db: Db, id: string, nowMs: number, why: string): void {
  log.warn('reminder disabled', { id, why });
  db.raw
    .prepare("UPDATE reminders SET state = 'cancelled', next_fire_at = NULL, recurrence_json = NULL, updated_at = ? WHERE id = ?")
    .run(nowMs, id);
}

/** Rows that fail to parse are disabled and skipped, so one bad row never blocks the others. */
function reminderRows(db: Db, rows: ReminderDbRow[]): ReminderRow[] {
  return rows.flatMap((r) => {
    try {
      return [toReminder(r)];
    } catch (e) {
      disableReminder(db, r.id, Date.now(), e instanceof Error ? e.name : 'unknown');
      return [];
    }
  });
}

/** Stores a row as is (no audit): missed-occurrence history. */
export function storeReminder(db: Db, row: ReminderRow): void {
  db.raw
    .prepare(`INSERT INTO reminders (${REMINDER_COLUMNS.join(', ')}) VALUES (${REMINDER_COLUMNS.map(() => '?').join(', ')})`)
    .run(...reminderValues(row));
}

/** Stores a new row (from `newReminder`) and audits it without its title. */
export function insertReminder(db: Db, row: ReminderRow): ReminderRow {
  db.raw.transaction(() => {
    storeReminder(db, row);
    appendAudit(db, {
      actor: row.createdBy,
      action: 'reminder.created',
      payload: { id: row.id, dueAt: row.dueAt, recurrence: row.recurrence !== null, createdBy: row.createdBy },
    });
  })();
  return getReminder(db, row.id)!;
}

export function getReminder(db: Db, id: string): ReminderRow | null {
  const r = db.raw.prepare('SELECT * FROM reminders WHERE id = ?').get(id) as ReminderDbRow | undefined;
  return r ? (reminderRows(db, [r])[0] ?? null) : null;
}

/** `active` (with missed occurrences): ringing first, then by due time; `done`: latest first; `all`: by due time, latest first. */
export function listReminders(db: Db, status: 'active' | 'done' | 'all', limit: number): ReminderRow[] {
  const sql = {
    active: `SELECT * FROM reminders WHERE (${ACTIVE_SQL} OR state = 'missed') ORDER BY state = 'ringing' DESC, due_at, id LIMIT ?`,
    done: "SELECT * FROM reminders WHERE state IN ('done', 'cancelled') ORDER BY updated_at DESC, id LIMIT ?",
    all: 'SELECT * FROM reminders ORDER BY due_at DESC, id LIMIT ?',
  }[status];
  return reminderRows(db, db.raw.prepare(sql).all(limit) as ReminderDbRow[]);
}

/** Reminders still to ring (missed history rows excluded): what the active cap counts. */
export function countActiveReminders(db: Db): number {
  return (db.raw.prepare(`SELECT COUNT(*) AS n FROM reminders WHERE ${ACTIVE_SQL}`).get() as { n: number }).n;
}

/** Active reminders due before `before` (late or today) and occurrences missed since `since`, by due time. */
export function recapReminders(db: Db, since: number, before: number, limit: number): ReminderRow[] {
  const sql = `SELECT * FROM reminders WHERE (${ACTIVE_SQL} AND due_at < ?) OR (state = 'missed' AND due_at >= ?) ORDER BY due_at, id LIMIT ?`;
  return reminderRows(db, db.raw.prepare(sql).all(before, since, limit) as ReminderDbRow[]);
}

/**
 * Writes every column of `row` but `id` and `created_at`; false if the id is unknown. `speechUnsafe` is sticky:
 * a patch can set it, never clear it (text an untrusted turn touched stays unspeakable).
 */
export function updateReminder(db: Db, id: string, patch: Partial<Omit<ReminderRow, 'id' | 'createdAt'>>): boolean {
  const current = getReminder(db, id);
  if (!current) return false;
  const speechUnsafe = current.speechUnsafe || (patch.speechUnsafe ?? false);
  const values = reminderValues({ ...current, ...patch, speechUnsafe, id, createdAt: current.createdAt });
  const cols = REMINDER_COLUMNS.slice(2);
  db.raw.prepare(`UPDATE reminders SET ${cols.map((c) => `${c} = ?`).join(', ')} WHERE id = ?`).run(...values.slice(2), id);
  return true;
}

/**
 * Undo: writes `before` back (updated at `nowMs`) only if the row was not written since `expectedUpdatedAt`; a newer
 * ring or follow-up keeps its own state and bookkeeping. The caller reconciles the scheduler after.
 */
export function restoreReminder(db: Db, before: ReminderRow, expectedUpdatedAt: number, nowMs: number): boolean {
  return db.raw.transaction(() => {
    const current = getReminder(db, before.id);
    if (!current || current.updatedAt !== expectedUpdatedAt) return false;
    return updateReminder(db, before.id, { ...before, updatedAt: nowMs });
  })();
}

/** The active reminder linked to a task, if any. */
export function activeReminderForTask(db: Db, taskId: string): ReminderRow | null {
  const r = db.raw
    .prepare(`SELECT * FROM reminders WHERE task_id = ? AND ${ACTIVE_SQL} ORDER BY due_at, id LIMIT 1`)
    .get(taskId) as ReminderDbRow | undefined;
  return r ? (reminderRows(db, [r])[0] ?? null) : null;
}

export function dueReminders(db: Db, nowMs: number): ReminderRow[] {
  return reminderRows(
    db,
    db.raw.prepare(`SELECT * FROM reminders WHERE ${ACTIVE_SQL} AND next_fire_at <= ? ORDER BY next_fire_at, id`).all(nowMs) as ReminderDbRow[],
  );
}

/** Recurring rows not yet rung whose due time was computed in another zone. */
export function rezoneCandidates(db: Db, tz: string): ReminderRow[] {
  return reminderRows(
    db,
    db.raw
      .prepare("SELECT * FROM reminders WHERE recurrence_json IS NOT NULL AND state IN ('scheduled', 'prealerted') AND tz != ?")
      .all(tz) as ReminderDbRow[],
  );
}

export function nextFireAt(db: Db): number | null {
  const r = db.raw.prepare(`SELECT MIN(next_fire_at) AS t FROM reminders WHERE ${ACTIVE_SQL}`).get() as { t: number | null };
  return r.t;
}

// --- Tasks -------------------------------------------------------------------

export type TaskStatus = 'open' | 'done' | 'deleted';

export interface TaskRow {
  id: string;
  title: string;
  notes: string | null;
  dueAt: number | null;
  status: TaskStatus;
  createdAt: number;
  updatedAt: number;
  doneAt: number | null;
  createdBy: 'user' | 'agent';
  speechUnsafe: boolean;
}

interface TaskDbRow {
  id: string;
  title: string;
  notes: string | null;
  due_at: number | null;
  status: string;
  created_at: number;
  updated_at: number;
  done_at: number | null;
  created_by: string;
  speech_unsafe: number;
}

const toTask = (t: TaskDbRow): TaskRow => ({
  id: t.id,
  title: t.title,
  notes: t.notes,
  dueAt: t.due_at,
  status: t.status as TaskStatus,
  createdAt: t.created_at,
  updatedAt: t.updated_at,
  doneAt: t.done_at,
  createdBy: t.created_by as TaskRow['createdBy'],
  speechUnsafe: t.speech_unsafe !== 0,
});

export function insertTask(
  db: Db,
  t: { title: string; notes?: string | null; dueAt?: number | null; createdBy: 'user' | 'agent'; speechUnsafe?: boolean },
  nowMs: number,
): TaskRow {
  const id = randomUUID();
  db.raw
    .prepare(
      "INSERT INTO tasks (id, title, notes, due_at, status, created_at, updated_at, created_by, speech_unsafe) VALUES (?, ?, ?, ?, 'open', ?, ?, ?, ?)",
    )
    .run(id, cleanText(t.title), cleanOrNull(t.notes), t.dueAt ?? null, nowMs, nowMs, t.createdBy, b(t.speechUnsafe ?? false));
  return getTask(db, id)!;
}

export function getTask(db: Db, id: string): TaskRow | null {
  const t = db.raw.prepare('SELECT * FROM tasks WHERE id = ?').get(id) as TaskDbRow | undefined;
  return t ? toTask(t) : null;
}

/** Undated tasks last; `all` never includes deleted ones. */
export function listTasks(db: Db, status: 'open' | 'done' | 'all', limit: number): TaskRow[] {
  const statuses = status === 'all' ? ['open', 'done'] : [status, status];
  return (
    db.raw
      .prepare('SELECT * FROM tasks WHERE status IN (?, ?) ORDER BY due_at IS NULL, due_at, created_at, id LIMIT ?')
      .all(...statuses, limit) as TaskDbRow[]
  ).map(toTask);
}

/**
 * `done_at` follows the status; false if the task is unknown or deleted. `speechUnsafe` (the acting turn's flag) is
 * sticky: once set it is never cleared.
 */
export function updateTask(
  db: Db,
  id: string,
  patch: { title?: string; notes?: string | null; dueAt?: number | null; status?: 'open' | 'done'; speechUnsafe?: boolean },
  nowMs: number,
): boolean {
  const t = getTask(db, id);
  if (!t || t.status === 'deleted') return false;
  const status = patch.status ?? t.status;
  const doneAt = status === 'done' ? (t.status === 'done' ? t.doneAt : nowMs) : null;
  db.raw
    .prepare(
      'UPDATE tasks SET title = ?, notes = ?, due_at = ?, status = ?, done_at = ?, updated_at = ?, speech_unsafe = (speech_unsafe OR ?) WHERE id = ?',
    )
    .run(
      patch.title === undefined ? t.title : cleanText(patch.title),
      patch.notes === undefined ? t.notes : cleanOrNull(patch.notes),
      patch.dueAt === undefined ? t.dueAt : patch.dueAt,
      status,
      doneAt,
      nowMs,
      b(patch.speechUnsafe ?? false),
      id,
    );
  return true;
}

/** Soft delete; the row is purged after the retention. */
export function deleteTask(db: Db, id: string, nowMs: number): boolean {
  return db.raw.prepare("UPDATE tasks SET status = 'deleted', updated_at = ? WHERE id = ? AND status != 'deleted'").run(nowMs, id).changes > 0;
}

/** Undoes `deleteTask`; false unless the task is deleted. */
export function restoreTask(db: Db, id: string, status: 'open' | 'done', nowMs: number): boolean {
  return db.raw.prepare("UPDATE tasks SET status = ?, updated_at = ? WHERE id = ? AND status = 'deleted'").run(status, nowMs, id).changes > 0;
}

// --- Notices -----------------------------------------------------------------

export interface NoticeRow {
  id: string;
  source: string;
  at: number;
  importance: 'important' | 'normal';
  title: string;
  body: string | null;
  sender: string | null;
  speechUnsafe: boolean;
  routed: 'voice' | 'bubble' | 'held' | 'dropped';
  recapId: string | null;
}

interface NoticeDbRow {
  id: string;
  source: string;
  at: number;
  importance: string;
  title: string;
  body: string | null;
  sender: string | null;
  speech_unsafe: number;
  routed: string;
  recap_id: string | null;
}

const toNotice = (n: NoticeDbRow): NoticeRow => ({
  id: n.id,
  source: n.source,
  at: n.at,
  importance: n.importance as NoticeRow['importance'],
  title: n.title,
  body: n.body,
  sender: n.sender,
  speechUnsafe: n.speech_unsafe !== 0,
  routed: n.routed as NoticeRow['routed'],
  recapId: n.recap_id,
});

export function insertNotice(db: Db, n: NoticeRow): void {
  db.raw
    .prepare(
      'INSERT INTO notices (id, source, at, importance, title, body, sender, speech_unsafe, routed, recap_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)',
    )
    .run(n.id, n.source, n.at, n.importance, cleanText(n.title), cleanOrNull(n.body), cleanOrNull(n.sender), b(n.speechUnsafe), n.routed, n.recapId);
}

export function getNotice(db: Db, id: string): NoticeRow | null {
  const r = db.raw.prepare('SELECT * FROM notices WHERE id = ?').get(id) as NoticeDbRow | undefined;
  return r ? toNotice(r) : null;
}

export function setNoticeRouted(db: Db, id: string, routed: NoticeRow['routed']): void {
  db.raw.prepare('UPDATE notices SET routed = ? WHERE id = ?').run(routed, id);
}

/** Notices held for the recap since `since` and not told by one yet, oldest first. */
export function heldNotices(db: Db, since: number): NoticeRow[] {
  return (
    db.raw.prepare("SELECT * FROM notices WHERE routed = 'held' AND recap_id IS NULL AND at >= ? ORDER BY at, id").all(since) as NoticeDbRow[]
  ).map(toNotice);
}

/** Held notices a recap told: never told again, never delivered live afterwards. */
export function consumeNotices(db: Db, ids: readonly string[], recapId: string): void {
  const stmt = db.raw.prepare("UPDATE notices SET recap_id = ? WHERE id = ? AND routed = 'held' AND recap_id IS NULL");
  for (const id of ids) stmt.run(recapId, id);
}

// --- Rules -------------------------------------------------------------------

export interface RuleRow {
  id: number;
  kind: 'mute';
  source: string | null;
  senderKey: string | null;
  category: string | null;
  createdAt: number;
  origin: string;
}

export function insertRule(db: Db, r: Omit<RuleRow, 'id'>): number {
  const info = db.raw
    .prepare('INSERT INTO rules (kind, source, sender_key, category, created_at, origin) VALUES (?, ?, ?, ?, ?, ?)')
    .run(r.kind, r.source, cleanOrNull(r.senderKey), r.category, r.createdAt, r.origin);
  return Number(info.lastInsertRowid);
}

export function deleteRule(db: Db, id: number): boolean {
  return db.raw.prepare('DELETE FROM rules WHERE id = ?').run(id).changes > 0;
}

export function listRules(db: Db): RuleRow[] {
  return (
    db.raw.prepare('SELECT * FROM rules ORDER BY id').all() as {
      id: number;
      kind: string;
      source: string | null;
      sender_key: string | null;
      category: string | null;
      created_at: number;
      origin: string;
    }[]
  ).map((r) => ({
    id: r.id,
    kind: r.kind as RuleRow['kind'],
    source: r.source,
    senderKey: r.sender_key,
    category: r.category,
    createdAt: r.created_at,
    origin: r.origin,
  }));
}

// --- Recaps ------------------------------------------------------------------

export function insertRecap(db: Db, recap: Recap): void {
  db.raw
    .prepare('INSERT INTO recaps (id, created_at, since, until, json, spoken) VALUES (?, ?, ?, ?, ?, ?)')
    .run(recap.id, recap.createdAt, recap.since, recap.until, JSON.stringify(recap), recap.spoken);
}

export function getRecap(db: Db, id: string): Recap | null {
  const r = db.raw.prepare('SELECT json FROM recaps WHERE id = ?').get(id) as { json: string } | undefined;
  return r ? (JSON.parse(r.json) as Recap) : null;
}

/** The last full recap: a retry (`until` before its creation, see `runRecap`) only adds to an earlier one. */
export function lastRecap(db: Db): Recap | null {
  const r = db.raw.prepare('SELECT json FROM recaps WHERE until >= created_at ORDER BY created_at DESC, id DESC LIMIT 1').get() as
    | { json: string }
    | undefined;
  return r ? (JSON.parse(r.json) as Recap) : null;
}

/** Some recap was stored in `[from, to)`. */
export function recapCreatedBetween(db: Db, from: number, to: number): boolean {
  return db.raw.prepare('SELECT 1 FROM recaps WHERE created_at >= ? AND created_at < ? LIMIT 1').get(from, to) !== undefined;
}

/** Recaps created before `before` (`recap.retention_days`). */
export function purgeRecaps(db: Db, before: number): void {
  db.raw.prepare('DELETE FROM recaps WHERE created_at < ?').run(before);
}

// --- Sessions ----------------------------------------------------------------

export interface SessionRow {
  id: number;
  startedAt: number;
  reason: string;
  endedAt: number | null;
}

export function startSession(db: Db, startedAt: number, reason: string): number {
  return Number(db.raw.prepare('INSERT INTO sessions (started_at, reason) VALUES (?, ?)').run(startedAt, reason).lastInsertRowid);
}

export function endSession(db: Db, id: number, endedAt: number): void {
  db.raw.prepare('UPDATE sessions SET ended_at = ? WHERE id = ? AND ended_at IS NULL').run(endedAt, id);
}

export function lastSession(db: Db): SessionRow | null {
  const s = db.raw.prepare('SELECT * FROM sessions ORDER BY id DESC LIMIT 1').get() as
    | { id: number; started_at: number; reason: string; ended_at: number | null }
    | undefined;
  return s ? { id: s.id, startedAt: s.started_at, reason: s.reason, endedAt: s.ended_at } : null;
}

/** A short absence: the session goes on. */
export function reopenSession(db: Db, id: number): void {
  db.raw.prepare('UPDATE sessions SET ended_at = NULL WHERE id = ?').run(id);
}

/** Some session started in `[from, to)`. */
export function sessionStartedBetween(db: Db, from: number, to: number): boolean {
  return db.raw.prepare('SELECT 1 FROM sessions WHERE started_at >= ? AND started_at < ? LIMIT 1').get(from, to) !== undefined;
}

/** The latest end of a session at or before `before`; null if none. */
export function lastSessionEnd(db: Db, before: number): number | null {
  const r = db.raw.prepare('SELECT MAX(ended_at) AS at FROM sessions WHERE ended_at <= ?').get(before) as { at: number | null };
  return r.at;
}

// --- Retention ---------------------------------------------------------------

/**
 * Removes finished or missed reminders, finished tasks, notices, recaps, automation runs and deleted automations older
 * than the retention (default 30 days); returns the counts removed.
 */
export function purgeExpired(db: Db, nowMs: number, retentionMs = RETENTION_MS) {
  const before = nowMs - retentionMs;
  const del = (sql: string) => db.raw.prepare(sql).run(before).changes;
  return db.raw.transaction(() => ({
    reminders: del("DELETE FROM reminders WHERE state IN ('done', 'cancelled', 'missed') AND updated_at < ?"),
    tasks: del("DELETE FROM tasks WHERE status IN ('done', 'deleted') AND updated_at < ?"),
    notices: del('DELETE FROM notices WHERE at < ?'),
    recaps: del('DELETE FROM recaps WHERE created_at < ?'),
    automationRuns: del('DELETE FROM automation_runs WHERE COALESCE(ended_at, scheduled_at) < ?'),
    automations: del('DELETE FROM automations WHERE deleted_at < ?'),
  }))();
}

// --- Automations -------------------------------------------------------------

export interface AutomationRow {
  id: string;
  title: string;
  /** The owner's own words, verbatim (cleaned to one line). */
  instruction: string;
  /** Exactly one of `schedule` and `on` (an event automation). */
  schedule: AutomationSchedule | null;
  on: EventCondition | null;
  tz: string;
  state: 'active' | 'paused';
  nextRunAt: number | null;
  createdAt: number;
  updatedAt: number;
  turnId: string | null;
  /** Display only; `revoked`: its grant was revoked (deleted, then restored): its sends wait for the owner. */
  sends: { app: string; recipient: string; revoked?: true } | null;
  deletedAt: number | null;
}

interface AutomationDbRow {
  id: string;
  title: string;
  instruction: string;
  times_json: string;
  date: string | null;
  recurrence_json: string | null;
  tz: string;
  state: string;
  next_run_at: number | null;
  created_at: number;
  updated_at: number;
  turn_id: string | null;
  sends_json: string | null;
  deleted_at: number | null;
  on_json: string | null;
}

/** Throws on a corrupt row (`automationRows` skips it). */
const toAutomation = (r: AutomationDbRow): AutomationRow => ({
  id: r.id,
  title: r.title,
  instruction: r.instruction,
  schedule:
    r.on_json !== null
      ? null
      : automationScheduleSchema.parse({
          times: JSON.parse(r.times_json),
          date: r.date,
          repeat: r.recurrence_json === null ? null : JSON.parse(r.recurrence_json),
        }),
  on: r.on_json === null ? null : eventConditionSchema.parse(JSON.parse(r.on_json)),
  tz: r.tz,
  state: r.state === 'paused' ? 'paused' : 'active',
  nextRunAt: r.next_run_at,
  createdAt: r.created_at,
  updatedAt: r.updated_at,
  turnId: r.turn_id,
  sends: r.sends_json === null ? null : (JSON.parse(r.sends_json) as AutomationRow['sends']),
  deletedAt: r.deleted_at,
});

function automationRows(rows: AutomationDbRow[]): AutomationRow[] {
  return rows.flatMap((r) => {
    try {
      return [toAutomation(r)];
    } catch (e) {
      log.warn('automation unreadable', { id: r.id, error: e instanceof Error ? e.name : 'unknown' });
      return [];
    }
  });
}

/** Stores a new automation (title and instruction cleaned to one line). */
export function insertAutomation(db: Db, a: AutomationRow): void {
  db.raw
    .prepare(
      `INSERT INTO automations (id, title, instruction, times_json, date, recurrence_json, tz, state, next_run_at, created_at, updated_at, turn_id, sends_json, deleted_at, on_json)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    )
    .run(
      a.id, cleanText(a.title), cleanText(a.instruction), JSON.stringify(a.schedule?.times ?? []), a.schedule?.date ?? null,
      a.schedule?.repeat ? JSON.stringify(a.schedule.repeat) : null, a.tz, a.state, a.nextRunAt, a.createdAt, a.updatedAt,
      a.turnId, a.sends ? JSON.stringify(a.sends) : null, a.deletedAt, a.on ? JSON.stringify(a.on) : null,
    );
}

/** Not deleted. */
export function getAutomation(db: Db, id: string): AutomationRow | null {
  const r = db.raw.prepare('SELECT * FROM automations WHERE id = ? AND deleted_at IS NULL').get(id) as AutomationDbRow | undefined;
  return r ? (automationRows([r])[0] ?? null) : null;
}

/** Not deleted, oldest first. */
export function listAutomations(db: Db, limit: number): AutomationRow[] {
  return automationRows(db.raw.prepare('SELECT * FROM automations WHERE deleted_at IS NULL ORDER BY created_at, id LIMIT ?').all(limit) as AutomationDbRow[]);
}

export function countAutomations(db: Db): number {
  return (db.raw.prepare('SELECT COUNT(*) AS n FROM automations WHERE deleted_at IS NULL').get() as { n: number }).n;
}

export function updateAutomation(
  db: Db,
  id: string,
  patch: { state?: AutomationRow['state']; nextRunAt?: number | null; deletedAt?: number | null; sends?: AutomationRow['sends'] },
  nowMs: number,
): boolean {
  const sets: string[] = ['updated_at = ?'];
  const values: unknown[] = [nowMs];
  if (patch.state !== undefined) (sets.push('state = ?'), values.push(patch.state));
  if (patch.nextRunAt !== undefined) (sets.push('next_run_at = ?'), values.push(patch.nextRunAt));
  if (patch.deletedAt !== undefined) (sets.push('deleted_at = ?'), values.push(patch.deletedAt));
  if (patch.sends !== undefined) (sets.push('sends_json = ?'), values.push(patch.sends === null ? null : JSON.stringify(patch.sends)));
  return db.raw.prepare(`UPDATE automations SET ${sets.join(', ')} WHERE id = ?`).run(...values, id).changes > 0;
}

/** Undoes a soft delete. */
export function undeleteAutomation(db: Db, id: string, nowMs: number): boolean {
  return db.raw.prepare('UPDATE automations SET deleted_at = NULL, updated_at = ? WHERE id = ? AND deleted_at IS NOT NULL').run(nowMs, id).changes > 0;
}

/** Active automations whose next run is due. */
export function dueAutomations(db: Db, nowMs: number): AutomationRow[] {
  return automationRows(
    db.raw
      .prepare("SELECT * FROM automations WHERE deleted_at IS NULL AND state = 'active' AND next_run_at IS NOT NULL AND next_run_at <= ? ORDER BY next_run_at")
      .all(nowMs) as AutomationDbRow[],
  );
}

export function nextAutomationRunAt(db: Db): number | null {
  const r = db.raw
    .prepare("SELECT MIN(next_run_at) AS at FROM automations WHERE deleted_at IS NULL AND state = 'active'")
    .get() as { at: number | null };
  return r.at;
}

/** `queued` and `running` while pending; then the final status. */
export type RunDbStatus = AutomationRunStatus | 'queued' | 'running';

export interface AutomationRunRow {
  id: string;
  automationId: string;
  scheduledAt: number;
  startedAt: number | null;
  endedAt: number | null;
  status: RunDbStatus;
  result: string | null;
  speechUnsafe: boolean;
  localOnly: boolean;
  conversationId: string | null;
  recapId: string | null;
}

interface RunDbRow {
  id: string;
  automation_id: string;
  scheduled_at: number;
  started_at: number | null;
  ended_at: number | null;
  status: string;
  result: string | null;
  speech_unsafe: number;
  local_only: number;
  conversation_id: string | null;
  recap_id: string | null;
}

const toRun = (r: RunDbRow): AutomationRunRow => ({
  id: r.id,
  automationId: r.automation_id,
  scheduledAt: r.scheduled_at,
  startedAt: r.started_at,
  endedAt: r.ended_at,
  status: r.status as RunDbStatus,
  result: r.result,
  speechUnsafe: r.speech_unsafe !== 0,
  localOnly: r.local_only !== 0,
  conversationId: r.conversation_id,
  recapId: r.recap_id,
});

/** Characters of a stored run result at most. */
export const RUN_RESULT_MAX = 4000;

export function insertRun(db: Db, r: { id: string; automationId: string; scheduledAt: number; status: RunDbStatus; endedAt?: number | null }): void {
  db.raw
    .prepare('INSERT INTO automation_runs (id, automation_id, scheduled_at, status, ended_at) VALUES (?, ?, ?, ?, ?)')
    .run(r.id, r.automationId, r.scheduledAt, r.status, r.endedAt ?? null);
}

export function updateRun(
  db: Db,
  id: string,
  patch: Partial<Pick<AutomationRunRow, 'startedAt' | 'endedAt' | 'status' | 'result' | 'speechUnsafe' | 'localOnly' | 'conversationId'>>,
): void {
  const cols: Record<string, unknown> = {
    started_at: patch.startedAt,
    ended_at: patch.endedAt,
    status: patch.status,
    result: patch.result === undefined || patch.result === null ? patch.result : Array.from(cleanText(patch.result)).slice(0, RUN_RESULT_MAX).join(''),
    speech_unsafe: patch.speechUnsafe === undefined ? undefined : b(patch.speechUnsafe),
    local_only: patch.localOnly === undefined ? undefined : b(patch.localOnly),
    conversation_id: patch.conversationId,
  };
  const set = Object.entries(cols).filter(([, v]) => v !== undefined);
  if (set.length === 0) return;
  db.raw.prepare(`UPDATE automation_runs SET ${set.map(([k]) => `${k} = ?`).join(', ')} WHERE id = ?`).run(...set.map(([, v]) => v), id);
}

export function getRun(db: Db, id: string): AutomationRunRow | null {
  const r = db.raw.prepare('SELECT * FROM automation_runs WHERE id = ?').get(id) as RunDbRow | undefined;
  return r ? toRun(r) : null;
}

/** Runs still `queued` or `running` (a brain that stopped mid-way), oldest first. */
export function pendingRuns(db: Db): AutomationRunRow[] {
  return (db.raw.prepare("SELECT * FROM automation_runs WHERE status IN ('queued', 'running') ORDER BY scheduled_at, id").all() as RunDbRow[]).map(toRun);
}

/** Drops an automation's queued runs (paused or deleted). */
export function deleteQueuedRuns(db: Db, automationId: string): void {
  db.raw.prepare("DELETE FROM automation_runs WHERE automation_id = ? AND status = 'queued'").run(automationId);
}

/** Runs started since `sinceMs` (the daily cap). */
export function runsStartedSince(db: Db, sinceMs: number): number {
  return (db.raw.prepare('SELECT COUNT(*) AS n FROM automation_runs WHERE started_at >= ?').get(sinceMs) as { n: number }).n;
}

/** The latest finished run of an automation. */
export function lastRun(db: Db, automationId: string): { at: number; status: AutomationRunStatus } | null {
  const r = db.raw
    .prepare(
      "SELECT COALESCE(ended_at, scheduled_at) AS at, status FROM automation_runs WHERE automation_id = ? AND status NOT IN ('queued', 'running') ORDER BY at DESC, rowid DESC LIMIT 1",
    )
    .get(automationId) as { at: number; status: AutomationRunStatus } | undefined;
  return r ?? null;
}

/** Finished runs not yet told by a recap, ended in the window, with their automation's title (deleted ones included). */
export function recapRuns(db: Db, since: number, until: number, limit: number): (AutomationRunRow & { title: string })[] {
  const rows = db.raw
    .prepare(
      `SELECT r.*, a.title AS title FROM automation_runs r JOIN automations a ON a.id = r.automation_id
       WHERE r.recap_id IS NULL AND r.status NOT IN ('queued', 'running') AND COALESCE(r.ended_at, r.scheduled_at) BETWEEN ? AND ?
       ORDER BY COALESCE(r.ended_at, r.scheduled_at) DESC LIMIT ?`,
    )
    .all(since, until, limit) as (RunDbRow & { title: string })[];
  return rows.map((r) => ({ ...toRun(r), title: r.title }));
}

/** The runs a recap told. */
export function markRunsRecapped(db: Db, ids: readonly string[], recapId: string): void {
  const stmt = db.raw.prepare('UPDATE automation_runs SET recap_id = ? WHERE id = ? AND recap_id IS NULL');
  for (const id of ids) stmt.run(recapId, id);
}
