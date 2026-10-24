import { randomUUID } from 'node:crypto';
import {
  UNMUTABLE_CATEGORIES,
  type Automation,
  type AutomationRunStatus,
  type AutomationSchedule,
  type DailyEvent,
  type DailyTask,
  type EventCondition,
  type PanelSnapshot,
  type Recap,
  type Reminder,
} from '@ifa/protocol';
import type { ScheduledParams, ScheduledResult } from '../agent/service.js';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { sourcePolicy } from '../legba/sources.js';
import { speak } from '../legba/speech.js';
import { log } from '../log.js';
import type { RpcServer } from '../rpc/server.js';
import { setSetting } from '../settings/store.js';
import { CalendarSoon, EventHub, MAX_WATCHED_FOLDERS, sameFolder, type SystemEvent, type WatchAnswer } from '../triggers/events.js';
import type { AutomationApi, DailyApi, SettingsReader, ToolDeps } from '../tools/types.js';
import { AutomationRunner } from './automationRunner.js';
import { MAX_AUTOMATIONS, TooManyAutomationsError, nextRunAt, validateSchedule } from './automations.js';
import { ActionFeed, JobRegistry } from './feed.js';
import { Deliverer, cardId, type Notice } from './notices.js';
import { createRecapRegistry, recapSettings, runRecap, type RecapRunDeps } from './recap/run.js';
import type { ScreenReader } from './recap/screen.js';
import { senderKey, type MuteRule, type TriageDeps } from './recap/triage.js';
import {
  DEFAULT_REMINDER_CFG,
  MAX_ACTIVE_REMINDERS,
  TooManyRemindersError,
  isActive,
  newReminder,
  type AlertSpec,
  type ReminderAction,
  type ReminderCfg,
  type ReminderRow,
} from './reminders.js';
import * as repo from './repo.js';
import { createSendGrant, revokeSendGrant, runSent, syncSendGrants, type SendGrantApp } from '../tasks/grants.js';
import { Scheduler } from './scheduler.js';
import { SessionTracker, greeting, sessionPlan, type PowerState, type SessionStart } from './session.js';

const PANEL_MAX = 50;
const PANEL_NEXT = 20;
const DAY_MS = 86_400_000;
const DND_TOGGLE_MS = 3_600_000;
/** Local day (its start) of the last recap re-run after a restart. */
const RECAP_RERUN_KEY = 'recap.rerun_day';
/** A recap screen read that waited too long for the screen (`busy`) is tried again once, this much later. */
export const RECAP_RETRY_MS = 20 * 60_000;

export interface DailyServiceOptions {
  db: Db;
  server: Pick<RpcServer, 'notify' | 'request'>;
  settings: SettingsReader;
  now?: () => number;
  timeZone?: () => string;
  setTimer?: typeof setTimeout;
  clearTimer?: typeof clearTimeout;
}

const CLOSED_REASON = { done: 'done', snooze: 'snoozed', cancel: 'cancelled', reschedule: 'superseded', silence: 'dismissed' } as const;

/** Integer setting within bounds, else `fallback`. */
function intSetting(settings: SettingsReader, key: string, min: number, max: number, fallback: number): number {
  const v = settings.get(key);
  return typeof v === 'number' && Number.isInteger(v) && v >= min && v <= max ? v : fallback;
}

export const toReminder = (r: ReminderRow): Reminder => ({
  id: r.id,
  title: r.title,
  dueAt: r.dueAt,
  localTime: r.localTime,
  recurrence: r.recurrence,
  prealertMin: r.prealertMin,
  channel: r.channel,
  state: r.state,
  late: r.late,
  repeats: r.repeats,
  createdBy: r.createdBy,
  taskId: r.taskId,
});

export const toAutomation = (a: repo.AutomationRow, lastRun: Automation['lastRun']): Automation => ({
  id: a.id,
  title: a.title,
  instruction: a.instruction,
  schedule: a.schedule,
  on: a.on,
  state: a.state,
  nextRunAt: a.state === 'active' ? a.nextRunAt : null,
  lastRun,
  sends: a.sends,
});

export const toTask = (t: repo.TaskRow): DailyTask => ({
  id: t.id,
  title: t.title,
  notes: t.notes,
  dueAt: t.dueAt,
  status: t.status === 'done' ? 'done' : 'open',
  createdAt: t.createdAt,
  doneAt: t.doneAt,
});

/**
 * Reminders, tasks and notices for the RPC handlers and the agent tools: the scheduler rings, the deliverer decides
 * where each alert goes, and every change tells the panel (`daily.event {kind:'panel_changed'}`) once committed.
 */
export class DailyService implements DailyApi, AutomationApi {
  readonly jobs: JobRegistry;
  readonly feed: ActionFeed;
  private readonly scheduler: Scheduler;
  private readonly deliverer: Deliverer;
  private readonly runner: AutomationRunner;
  private readonly hub: EventHub;
  private readonly calendarSoon: CalendarSoon;
  private readonly now: () => number;
  private readonly timeZone: () => string;
  private closed = false;
  /** Until `configureRecap`: Ifa's own sources, no model (everything external stays unclassified). */
  private recapEnv: Pick<RecapRunDeps, 'registry' | 'pick'>;
  private recapRun: { id: string; done: Promise<Recap> } | null = null;
  private recapRetry: ReturnType<typeof setTimeout> | null = null;
  private readonly sessions: SessionTracker;
  /** The greeting of the last session start, once said (tests await it through `power`). */
  private greeted: Promise<void> = Promise.resolve();
  /** The retention purge runs at start, then once a day on the shared timer. */
  private nextPurgeAt = Infinity;

  constructor(private readonly o: DailyServiceOptions) {
    this.now = o.now ?? Date.now;
    this.timeZone = o.timeZone ?? (() => Intl.DateTimeFormat().resolvedOptions().timeZone);
    const changed = () => this.changed();
    this.jobs = new JobRegistry(this.now, changed);
    this.feed = new ActionFeed(changed);
    const timers = {
      ...(o.setTimer ? { setTimer: o.setTimer } : {}),
      ...(o.clearTimer ? { clearTimer: o.clearTimer } : {}),
    };
    this.deliverer = new Deliverer({
      db: o.db,
      settings: o.settings,
      core: o.server,
      emit: (ev) => this.emit(ev),
      speak: (t, opts) => speak(o.server, t, opts),
      // shortcut: the brain does not know whether the owner is enrolled; the core drops speech when voice is off.
      voiceEnabled: () => o.settings.get('agent.reply_voice') !== false,
      now: this.now,
      ...timers,
    });
    this.runner = new AutomationRunner({
      db: o.db,
      settings: o.settings,
      deliver: this.deliverer,
      core: o.server,
      now: this.now,
      timeZone: this.timeZone,
      rearm: () => this.scheduler.reconcile(),
      changed,
      ...timers,
    });
    const listActive = () => this.listAutomations().filter((a) => a.state === 'active' && a.on !== null);
    this.hub = new EventHub({ runner: this.runner, core: o.server, listActive });
    this.calendarSoon = new CalendarSoon({
      core: o.server,
      settings: o.settings,
      policy: (source) => sourcePolicy(o.settings, source),
      now: this.now,
      listActive,
    });
    // One timer for reminders, automations and the calendar's « N minutes before ».
    this.scheduler = new Scheduler({
      db: o.db,
      now: this.now,
      timeZone: this.timeZone,
      cfg: () => this.cfg(),
      deliver: (a, r) => this.ring(a, r),
      extra: {
        nextAt: () => {
          const t = Math.min(this.runner.nextAt() ?? Infinity, this.calendarSoon.nextAt() ?? Infinity, this.nextPurgeAt);
          return Number.isFinite(t) ? t : null;
        },
        due: (now) => {
          if (now >= this.nextPurgeAt) this.purge(now);
          this.runner.due(now);
          for (const { automationId, event } of this.calendarSoon.due(now)) this.runner.onEvent(event, automationId);
        },
      },
      ...timers,
    });
    this.recapEnv = { registry: this.recapRegistry(), pick: async () => null };
    this.sessions = new SessionTracker({
      db: o.db,
      settings: o.settings,
      now: this.now,
      timeZone: this.timeZone,
      onSessionStart: (s) => {
        this.greeted = this.sessionStarted(s);
      },
    });
  }

  /** Every recap source (weather and calendar through `tools`) and the triage model, once the agent exists. */
  configureRecap(env: { tools: ToolDeps; pick: TriageDeps['pick']; screenReader?: () => ScreenReader | null }): void {
    this.recapEnv = { registry: this.recapRegistry(env.tools, env.screenReader), pick: env.pick };
  }

  /** The agent runs automations' turns from now on. */
  configureAutomations(agent: { runScheduled(o: ScheduledParams): Promise<ScheduledResult> }): void {
    this.runner.configure(agent);
  }

  /** Starts a recap, or joins the one already running. `speak: false`: its card only. */
  startRecap(
    reason: 'session' | 'manual' | 'retry',
    opts: { speak?: boolean; retry?: { sources: readonly string[]; since: number; until: number }; screenHeld?: boolean } = {},
  ): { id: string; done: Promise<Recap> } {
    if (this.recapRun) return this.recapRun;
    const id = randomUUID();
    const done = runRecap(
      { reason, now: this.now(), id, ...(opts.retry ? { retry: opts.retry } : {}), ...(opts.screenHeld ? { screenHeld: true as const } : {}) },
      {
        db: this.o.db,
        settings: this.o.settings,
        ...this.recapEnv,
        jobs: this.jobs,
        emit: (ev) => this.emit(ev),
        deliver: (r) => this.deliverer.recap(r, opts),
      },
    )
      .then((recap) => {
        if (reason !== 'retry') this.retryBusy(recap);
        return recap;
      })
      .finally(() => {
        this.recapRun = null;
      });
    const run = { id, done };
    this.recapRun = run;
    return run;
  }

  runRecap(reason: 'session' | 'manual'): Promise<Recap> {
    return this.startRecap(reason).done;
  }

  /** Screen sources that were `busy` (the owner held the screen): read once more later, shown only, same window. */
  private retryBusy(recap: Recap): void {
    const sources = recap.sources.filter((s) => s.reason === 'busy').map((s) => s.id);
    if (sources.length === 0 || this.closed || this.recapRetry) return;
    this.recapRetry = setTimeout(() => {
      this.recapRetry = null;
      // Nobody at an unlocked Mac (or unknown): the sources stay `busy`, never read for no one.
      void this.screenFree().then((free) => {
        if (this.closed || !free) return;
        this.startRecap('retry', { speak: false, retry: { sources, since: recap.since, until: recap.until } }).done.catch((e) =>
          log.error('recap retry failed', { error: e instanceof Error ? e.name : 'unknown' }),
        );
      });
    }, RECAP_RETRY_MS);
    this.recapRetry.unref?.();
  }

  /** The Mac is unlocked and awake, as the core says (`system.presence`); unknown: no. */
  private screenFree(): Promise<boolean> {
    return this.o.server.request('system.presence', {}).then(
      (p) => !p.locked,
      () => false,
    );
  }

  /** After `brain.init`: rings what is due and tells the core the do-not-disturb state. */
  start(): void {
    if (this.closed) return;
    this.purge(this.now());
    try {
      this.runner.start();
      this.scheduler.start();
    } catch (e) {
      log.error('reminders not started', { error: e instanceof Error ? e.name : 'unknown' });
    }
    this.syncDnd();
    this.syncSendGrants();
    void this.eventsChanged(true);
    // The brain stopped mid-recap: the day's recap runs again, shown only (a restarted brain does not start talking),
    // once a day at most (the attempt is stored first), so a crash loop does not spend a model call per start.
    try {
      const day = recapSettings(this.o.settings).enabled ? this.sessions.recapPending() : null;
      if (day !== null && this.o.settings.get(RECAP_RERUN_KEY) !== day) {
        setSetting(this.o.db, RECAP_RERUN_KEY, day);
        // Right at launch the Mac may be locked: its screen sources then wait (`busy`, retried later).
        void this.screenFree().then((free) => {
          if (this.closed) return;
          this.startRecap('session', { speak: false, ...(free ? {} : { screenHeld: true }) }).done.catch((e) =>
            log.error('session recap failed', { error: e instanceof Error ? e.name : 'unknown' }),
          );
        });
      }
    } catch (e) {
      log.error('session recap not checked', { error: e instanceof Error ? e.name : 'unknown' });
    }
  }

  close(): void {
    this.closed = true;
    if (this.recapRetry) clearTimeout(this.recapRetry);
    this.scheduler.stop();
    this.runner.close();
  }

  /** Re-sends the do-not-disturb state to a core that just became ready. */
  syncDnd(): void {
    this.deliverer.syncDnd();
  }

  /** Pauses or resumes reminders and deliveries, and tracks sessions; resolves once a session start was greeted. */
  power(state: PowerState, at: number): Promise<void> {
    if (state === 'sleep' || state === 'lock') this.scheduler.pause(state);
    if (state === 'wake') this.scheduler.resume('sleep');
    if (state === 'unlock') this.scheduler.resume('lock');
    this.deliverer.power(state);
    this.runner.power(state);
    if (state === 'wake' || state === 'unlock' || state === 'launch') {
      this.hub.emit({ kind: 'power', state, at });
      if (state !== 'launch') void this.refreshCalendar(true);
    }
    try {
      this.sessions.power(state, at);
    } catch (e) {
      log.error('session not tracked', { error: e instanceof Error ? e.name : 'unknown' });
    }
    return this.greeted;
  }

  /** The system zone changed (already adopted): recurring reminders follow it, what became due rings. */
  timeZoneChanged(): void {
    this.scheduler.reconcile();
    this.changed();
  }

  /**
   * A short answer the voiceprint could not check: it may only act on the reminder whose question was just spoken
   * (done, snooze, dismiss). Never a turn, a tool or an approval.
   */
  answer(text: string): void {
    const a = this.deliverer.takeAnswer(text);
    if (!a) return;
    const action: ReminderAction =
      a.action === 'dismiss'
        ? { action: 'silence' }
        : a.action === 'done'
          ? { action: 'done' }
          : { action: 'snooze', ...(a.minutes ? { minutes: a.minutes } : {}) };
    this.actOnReminder(a.reminderId, action, 'user');
  }

  async submitNotice(n: Notice): Promise<void> {
    // A dropped notice (invalid, refused source, source off) starts nothing either.
    if ((await this.deliverer.notice(n)) !== 'dropped') this.hub.emit({ kind: 'notice', notice: n });
  }

  /** `system.app_activated` / `system.file_added` from the core (only what `events.watch` asked for). */
  systemEvent(ev: SystemEvent): void {
    this.hub.emit(ev);
  }

  /** A watched folder can no longer be read: its automations are paused (macOS will not ask again by itself). */
  folderDenied(folder: string): void {
    for (const a of this.listAutomations()) {
      if (a.state === 'active' && a.on?.kind === 'file_added' && sameFolder(a.on.folder, folder)) this.setAutomationState(a.id, 'paused', 'system');
    }
  }

  /** The core's answer for a folder a new automation would watch (with the active ones); never a prompt. */
  async checkFolder(folder: string): Promise<WatchAnswer | null> {
    const watched: string[] = [];
    for (const { state, on } of this.listAutomations()) {
      if (state === 'active' && on?.kind === 'file_added' && !watched.some((f) => sameFolder(f, on.folder))) watched.push(on.folder);
    }
    if (watched.length >= MAX_WATCHED_FOLDERS) return { path: folder, ok: false, reason: 'too_many' };
    const answers = await this.hub.refreshWatch(folder);
    const answer = answers?.[watched.length] ?? null;
    // Refused: the live watch goes back to the active automations alone.
    if (!answer?.ok) void this.hub.refreshWatch();
    return answer;
  }

  /** Whether a « before a calendar event » condition can work now. */
  calendarAvailable(): Promise<boolean> {
    return this.calendarSoon.available();
  }

  /** Manual do-not-disturb, kept across restarts (`notify.dnd_until`). */
  setDnd(until: number | null): void {
    setSetting(this.o.db, 'notify.dnd_until', until);
    this.deliverer.dnd(until);
    this.changed();
  }

  /** Manual do-not-disturb is on now. */
  dndOn(): boolean {
    return this.deliverer.dndState().until !== null;
  }

  /** A tap or hotkey's `dnd_toggle`: off when a manual one is on, else on for an hour (the panel's « pendant 1 h »). */
  toggleDnd(): void {
    this.setDnd(this.deliverer.dndState().until !== null ? null : this.now() + DND_TOGGLE_MS);
  }

  snapshot(): PanelSnapshot {
    const active = repo.listReminders(this.o.db, 'active', 500);
    const ringing = active.filter((r) => r.state === 'ringing').slice(0, PANEL_MAX);
    const next = active.filter((r) => r.state !== 'ringing').slice(0, Math.min(PANEL_NEXT, PANEL_MAX - ringing.length));
    return {
      reminders: [...ringing, ...next].map(toReminder),
      tasks: repo.listTasks(this.o.db, 'open', PANEL_MAX).map(toTask),
      jobs: this.jobs.list(),
      actions: this.feed.latest(),
      dnd: this.deliverer.dndState(),
      lastRecapId: repo.lastRecap(this.o.db)?.id ?? null,
    };
  }

  // --- DailyApi --------------------------------------------------------------------------

  createReminder(r: Parameters<DailyApi['createReminder']>[0]): ReminderRow {
    const title = repo.cleanText(r.title);
    if (!title) throw new RangeError('empty title');
    if (this.activeReminderCount() >= MAX_ACTIVE_REMINDERS) throw new TooManyRemindersError();
    const row = newReminder(
      {
        ...r,
        id: randomUUID(),
        title,
        prealertMin: r.prealertMin ?? intSetting(this.o.settings, 'reminders.prealert_min', 0, 1440, 5),
        channel: r.channel ?? this.defaultChannel(),
      },
      this.now(),
      this.timeZone(),
    );
    const stored = repo.insertReminder(this.o.db, row);
    this.scheduler.reconcile();
    this.changed();
    return stored;
  }

  actOnReminder(id: string, action: ReminderAction, by: 'user' | 'agent'): ReminderRow | null {
    this.deliverer.forget(id);
    const next = this.scheduler.act(id, action, by);
    if (!next) return null;
    this.emit({ kind: 'alert_closed', id: cardId('reminder:', id), reason: CLOSED_REASON[action.action] });
    this.changed();
    return next;
  }

  restoreReminder(before: ReminderRow, expectedUpdatedAt: number, by: 'user' | 'agent'): boolean {
    const { db } = this.o;
    const ok = db.raw.transaction(() => {
      // Bringing a finished reminder back takes a place under the cap.
      const current = repo.getReminder(db, before.id);
      if (current && isActive(before.state) && !isActive(current.state) && this.activeReminderCount() >= MAX_ACTIVE_REMINDERS) {
        throw new TooManyRemindersError();
      }
      if (!repo.restoreReminder(db, before, expectedUpdatedAt, this.now())) return false;
      appendAudit(db, { actor: by, action: 'reminder.restored', payload: { id: before.id } });
      return true;
    })();
    if (!ok) return false;
    this.scheduler.reconcile();
    // An undone « done » brings the card back, silently.
    const row = repo.getReminder(db, before.id);
    if (row?.state === 'ringing') this.ring({ type: 'reminder', reminderId: row.id, at: row.dueAt, late: row.late, superseded: true }, row);
    this.changed();
    return true;
  }

  activeReminderCount(): number {
    return repo.countActiveReminders(this.o.db);
  }

  reminderForTask(taskId: string): ReminderRow | null {
    return repo.activeReminderForTask(this.o.db, taskId);
  }

  listReminders(status: 'active' | 'done' | 'all', limit: number): ReminderRow[] {
    return repo.listReminders(this.o.db, status, limit);
  }

  ringing(): ReminderRow[] {
    return repo.listReminders(this.o.db, 'active', PANEL_MAX).filter((r) => r.state === 'ringing');
  }

  addTask(t: Parameters<DailyApi['addTask']>[0]): repo.TaskRow {
    if (!repo.cleanText(t.title)) throw new RangeError('empty title');
    const { db } = this.o;
    const row = db.raw.transaction(() => {
      const row = repo.insertTask(db, t, this.now());
      appendAudit(db, { actor: t.createdBy, action: 'task.added', payload: { id: row.id, createdBy: t.createdBy } });
      return row;
    })();
    this.changed();
    return row;
  }

  updateTask(id: string, patch: Parameters<DailyApi['updateTask']>[1], by: 'user' | 'agent'): boolean {
    if (patch.title !== undefined && !repo.cleanText(patch.title)) return false;
    return this.mutateTask(by, 'task.updated', { id, ...(patch.status ? { status: patch.status } : {}) }, () =>
      repo.updateTask(this.o.db, id, patch, this.now()),
    );
  }

  listTasks(status: 'open' | 'done' | 'all', limit: number): repo.TaskRow[] {
    return repo.listTasks(this.o.db, status, limit);
  }

  removeTask(id: string, by: 'user' | 'agent'): boolean {
    return this.mutateTask(by, 'task.removed', { id }, () => repo.deleteTask(this.o.db, id, this.now()));
  }

  restoreTask(id: string, status: 'open' | 'done', by: 'user' | 'agent'): boolean {
    return this.mutateTask(by, 'task.restored', { id }, () => repo.restoreTask(this.o.db, id, status, this.now()));
  }

  recap(id?: string): Recap | null {
    return id === undefined ? repo.lastRecap(this.o.db) : repo.getRecap(this.o.db, id);
  }

  /** The notice card's « mute » button: that sender of that source is not told about again (never a broader rule). */
  muteNotice(noticeId: string): boolean {
    const n = repo.getNotice(this.o.db, noticeId);
    if (!n || n.sender === null || senderKey(n.sender) === '') return false;
    this.addMuteRule({ source: n.source, senderKey: senderKey(n.sender), category: null }, 'user');
    return true;
  }

  addMuteRule(rule: MuteRule, by: 'user' | 'agent'): number {
    if (rule.senderKey === null && rule.category !== null && UNMUTABLE_CATEGORIES.has(rule.category)) {
      throw new Error('category not mutable');
    }
    const { db } = this.o;
    return db.raw.transaction(() => {
      const id = repo.insertRule(db, { kind: 'mute', ...rule, createdAt: this.now(), origin: by });
      // Which fields are set, never their values (a sender name is content).
      appendAudit(db, { actor: by, action: 'recap.muted', payload: { id, fields: Object.keys(rule).filter((k) => rule[k as keyof MuteRule] !== null) } });
      return id;
    })();
  }

  deleteRule(id: number, by: 'user' | 'agent'): boolean {
    const { db } = this.o;
    return db.raw.transaction(() => {
      if (!repo.deleteRule(db, id)) return false;
      appendAudit(db, { actor: by, action: 'recap.unmuted', payload: { id } });
      return true;
    })();
  }

  // --- AutomationApi ----------------------------------------------------------------------

  createAutomation(a: {
    title: string;
    instruction: string;
    schedule: AutomationSchedule | null;
    on?: EventCondition | null;
    turnId: string | null;
    id?: string;
    sends?: { app: string; recipient: string };
  }): repo.AutomationRow {
    const { db } = this.o;
    const cut = (s: string, max: number) => Array.from(repo.cleanText(s)).slice(0, max).join('');
    const now = this.now();
    const tz = this.timeZone();
    const on = a.on ?? null;
    if ((a.schedule === null) === (on === null)) throw new RangeError('trigger');
    // A standing send's rate floor comes from its schedule.
    if (on && a.sends) throw new RangeError('sends');
    if (a.schedule) {
      const v = validateSchedule(a.schedule, new Date(now), tz);
      if (!v.ok) throw new RangeError(v.code);
    }
    const title = cut(a.title, 80);
    const instruction = cut(a.instruction, 500);
    if (!title || !instruction) throw new RangeError('empty');
    const row: repo.AutomationRow = {
      id: a.id ?? randomUUID(),
      title,
      instruction,
      schedule: a.schedule,
      on,
      tz,
      state: 'active',
      nextRunAt: null,
      createdAt: now,
      updatedAt: now,
      turnId: a.turnId,
      sends: a.sends ?? null,
      deletedAt: null,
    };
    row.nextRunAt = nextRunAt(row, now, tz);
    db.raw.transaction(() => {
      if (repo.countAutomations(db) >= MAX_AUTOMATIONS) throw new TooManyAutomationsError();
      repo.insertAutomation(db, row);
      appendAudit(db, {
        actor: 'user',
        action: 'automation.created',
        payload: { id: row.id, times: a.schedule?.times.length ?? 0, repeat: a.schedule?.repeat?.freq ?? null, on: on?.kind ?? null, sends: row.sends !== null },
      });
    })();
    this.scheduler.reconcile();
    this.changed();
    if (on) void this.eventsChanged(on.kind === 'calendar_soon');
    return repo.getAutomation(db, row.id)!;
  }

  listAutomations(): repo.AutomationRow[] {
    return repo.listAutomations(this.o.db, MAX_AUTOMATIONS);
  }

  /** `sent` for an automation that sends: whether the run's standing send went out (else it waits for the owner). */
  lastRun(id: string): { at: number; status: AutomationRunStatus; sent?: boolean } | null {
    const { db } = this.o;
    const last = repo.lastRun(db, id);
    if (!last || !repo.getAutomation(db, id)?.sends) return last;
    const run = db.raw
      .prepare("SELECT id FROM automation_runs WHERE automation_id = ? AND status NOT IN ('queued', 'running') ORDER BY COALESCE(ended_at, scheduled_at) DESC, rowid DESC LIMIT 1")
      .get(id) as { id: string } | undefined;
    return { ...last, sent: run !== undefined && runSent(db, run.id) };
  }

  /** Resuming skips what fell due during the pause: the next run is computed from now. */
  setAutomationState(id: string, state: repo.AutomationRow['state'], by: 'user' | 'agent' | 'system'): boolean {
    const row = repo.getAutomation(this.o.db, id);
    if (!row) return false;
    const now = this.now();
    const next = state === 'active' ? this.safeNextRun(row, now) : row.nextRunAt;
    return this.mutateAutomation(id, by, state === 'paused' ? 'pause' : 'resume', () => repo.updateAutomation(this.o.db, id, { state, nextRunAt: next }, now), state === 'paused');
  }

  /** Asks the core for the send grant of an automation about to be stored (its card, then Touch ID). */
  grantSend(o: { automationId: string; app: SendGrantApp; recipient: string; text: string; minGapMs: number }): Promise<{ grantId: string } | { error: 'refused' | 'invalid' }> {
    return createSendGrant({ core: this.o.server, db: this.o.db }, o);
  }

  /** Deleting (or editing: delete then create) revokes its send grant; undoing a delete never restores one. */
  removeAutomation(id: string, by: 'user' | 'agent'): boolean {
    const row = repo.getAutomation(this.o.db, id);
    if (!row) return false;
    const ok = this.mutateAutomation(id, by, 'delete', () => repo.updateAutomation(this.o.db, id, { deletedAt: this.now() }, this.now()), true);
    if (ok && row.sends !== null) {
      // Not revoked now (core away): the next sync drops it.
      revokeSendGrant({ core: this.o.server, db: this.o.db }, id, 'deleted').catch((e) =>
        log.warn('send grant not revoked', { error: e instanceof Error ? e.name : 'unknown' }),
      );
    }
    return ok;
  }

  /** The core keeps only the grants of automations that still exist (active or paused): at start and on each core (re)connection. */
  syncSendGrants(): void {
    let ids: string[];
    try {
      ids = this.listAutomations().map((a) => a.id);
    } catch (e) {
      log.error('send grants not synced', { error: e instanceof Error ? e.name : 'unknown' });
      return;
    }
    syncSendGrants({ core: this.o.server, db: this.o.db }, ids).catch((e) =>
      log.warn('send grants not synced', { error: e instanceof Error ? e.name : 'unknown' }),
    );
  }

  restoreAutomation(id: string, by: 'user' | 'agent'): boolean {
    const { db } = this.o;
    const now = this.now();
    return this.mutateAutomation(id, by, 'restore', () => {
      if (repo.getAutomation(db, id) === null && repo.countAutomations(db) >= MAX_AUTOMATIONS) throw new TooManyAutomationsError();
      if (!repo.undeleteAutomation(db, id, now)) return false;
      const row = repo.getAutomation(db, id);
      // Its send grant was revoked on delete and is never restored: the row says its sends wait.
      const sends = row?.sends ? { ...row.sends, revoked: true as const } : undefined;
      return row !== null && repo.updateAutomation(db, id, { nextRunAt: this.safeNextRun(row, now), ...(sends ? { sends } : {}) }, now);
    }, false);
  }

  // --- internal ---------------------------------------------------------------------------

  /** Retention (`recap.retention_days`); audited with counts only. Never throws: the timer calls it. */
  private purge(now: number): void {
    this.nextPurgeAt = now + DAY_MS;
    try {
      const counts = repo.purgeExpired(this.o.db, now, recapSettings(this.o.settings).retentionDays * DAY_MS);
      if (Object.values(counts).some((n) => n > 0)) appendAudit(this.o.db, { actor: 'system', action: 'daily.purged', payload: counts });
    } catch (e) {
      log.error('retention purge failed', { error: e instanceof Error ? e.name : 'unknown' });
    }
  }

  private safeNextRun(row: repo.AutomationRow, now: number): number | null {
    try {
      return nextRunAt(row, now, this.timeZone());
    } catch {
      return null;
    }
  }

  /** One transaction: the change and its audit line (ids only); then the timer and the panel follow. */
  private mutateAutomation(id: string, by: 'user' | 'agent' | 'system', action: string, write: () => boolean, drop: boolean): boolean {
    const { db } = this.o;
    const ok = db.raw.transaction(() => {
      if (!write()) return false;
      appendAudit(db, { actor: by, action: 'automation.acted', payload: { id, action } });
      return true;
    })();
    if (!ok) return false;
    if (drop) this.runner.drop(id);
    this.scheduler.reconcile();
    this.changed();
    void this.eventsChanged(false);
    return true;
  }

  /**
   * The event automations changed (or the brain started): the core's watch list follows the active ones, and the
   * calendar is read ahead again (`calendar`: at once) — the condition is paused when the settings no longer allow it.
   */
  private async eventsChanged(calendar: boolean): Promise<void> {
    await this.hub.refreshWatch();
    await this.refreshCalendar(calendar);
  }

  private async refreshCalendar(force: boolean): Promise<void> {
    if (!this.calendarSoon.allowed()) {
      for (const a of this.listAutomations()) if (a.state === 'active' && a.on?.kind === 'calendar_soon') this.setAutomationState(a.id, 'paused', 'system');
    }
    await this.calendarSoon.refresh(force);
    this.scheduler.reconcile();
  }

  /** The morning recap first (shown, said by the greeting), then the greeting; never throws. */
  private async sessionStarted(s: SessionStart): Promise<void> {
    this.deliverer.dropGreeting();
    const plan = sessionPlan(s, this.o.settings);
    let spoken: string | null = null;
    // A recap already running (manual) speaks for itself: the greeting stays plain.
    if (plan.recap && !this.recapRun) {
      try {
        spoken = (await this.startRecap('session', { speak: false }).done).spoken;
      } catch (e) {
        log.error('session recap failed', { error: e instanceof Error ? e.name : 'unknown' });
      }
    }
    if (!plan.greet || this.closed) return;
    try {
      await this.deliverer.greeting(greeting(this.o.settings, this.now(), this.timeZone(), spoken));
    } catch (e) {
      log.error('greeting failed', { error: e instanceof Error ? e.name : 'unknown' });
    }
  }

  private recapRegistry(tools?: ToolDeps, screenReader?: () => ScreenReader | null) {
    return createRecapRegistry({
      db: this.o.db,
      settings: this.o.settings,
      jobs: this.jobs,
      timeZone: this.timeZone,
      onCalendarRead: (items) => {
        this.calendarSoon.ingestWeb(items);
        this.scheduler.reconcile();
      },
      ...(tools ? { tools } : {}),
      ...(screenReader ? { screenReader } : {}),
    });
  }

  /** One transaction: the change and its audit row (ids only, never the title). */
  private mutateTask(by: 'user' | 'agent', action: string, payload: Record<string, unknown>, write: () => boolean): boolean {
    const { db } = this.o;
    const ok = db.raw.transaction(() => {
      if (!write()) return false;
      appendAudit(db, { actor: by, action, payload });
      return true;
    })();
    if (ok) this.changed();
    return ok;
  }

  private ring(a: AlertSpec, r: ReminderRow): void {
    // A re-announced card (restart, undo) is shown again, never spoken again.
    void this.deliverer.alert({ ...a, speech: a.superseded ? 'none' : 'title', channel: r.channel, speechUnsafe: r.speechUnsafe });
    this.changed();
  }

  private cfg(): ReminderCfg {
    const { settings } = this.o;
    const d = DEFAULT_REMINDER_CFG;
    return {
      ...d,
      repeatMin: intSetting(settings, 'reminders.repeat_min', 1, 1440, d.repeatMin),
      // Absent, null or invalid: follow-ups until done.
      maxRepeats: intSetting(settings, 'reminders.max_repeats', 1, 1000, 0) || d.maxRepeats,
      snoozeMin: intSetting(settings, 'reminders.snooze_min', 1, 1440, d.snoozeMin),
    };
  }

  private defaultChannel(): ReminderRow['channel'] {
    const v = this.o.settings.get('reminders.channel');
    return v === 'bubble' || v === 'voice' || v === 'both' ? v : 'both';
  }

  private changed(): void {
    this.emit({ kind: 'panel_changed' });
  }

  private emit(ev: DailyEvent): void {
    this.o.server.notify('daily.event', ev);
  }
}
