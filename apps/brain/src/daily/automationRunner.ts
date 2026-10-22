import { randomUUID } from 'node:crypto';
import type { Alert, AutomationRunStatus } from '@ifa/protocol';
import type { ScheduledParams, ScheduledResult } from '../agent/service.js';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { detectSuspicious } from '../legba/suspicious.js';
import { log } from '../log.js';
import type { CoreClient, SettingsReader } from '../tools/types.js';
import {
  DEFAULT_CATCHUP_MS,
  MAX_RUNS_PER_DAY,
  MIN_INTERVAL_MS,
  RUN_TIMEOUT_MS,
  latestRunAtOrBefore,
  nextRunAt,
  onDue,
} from './automations.js';
import { matchEvent, type SystemEvent } from '../triggers/events.js';
import { QUIET_REPROBE_MS, cardId, type Deliverer } from './notices.js';
import { runSent } from '../tasks/grants.js';
import {
  AUTOMATION_DONE_FR,
  AUTOMATION_FAILED_FR,
  AUTOMATION_GENERIC_FR,
  AUTOMATION_MISSED_FR,
  AUTOMATION_SEND_FR,
  AUTOMATION_WAITING_FR,
} from './phrases.fr.js';
import {
  cleanText,
  dueAutomations,
  getAutomation,
  insertRun,
  listAutomations,
  nextAutomationRunAt,
  pendingRuns,
  runsStartedSince,
  updateAutomation,
  updateRun,
  deleteQueuedRuns,
  type AutomationRow,
} from './repo.js';

const DAY = 86_400_000;
const MIN = 60_000;
/** Event runs of one automation are at least this far apart (`automations.event_cooldown_min`, 1..1440). */
export const DEFAULT_EVENT_COOLDOWN_MIN = 10;
const QUIET_PROBE_TIMEOUT_MS = 5_000;

export interface RunnerDeps {
  db: Db;
  settings: SettingsReader;
  deliver: Pick<Deliverer, 'automation'>;
  core: CoreClient;
  now: () => number;
  timeZone: () => string;
  /** The shared timer must move (a retry was planned). */
  rearm: () => void;
  /** The panel must refetch. */
  changed: () => void;
  setTimer?: typeof setTimeout;
  clearTimer?: typeof clearTimeout;
}

interface Queued {
  runId: string;
  automationId: string;
  scheduledAt: number;
  /** Already interrupted once by an owner turn: never retried again. */
  retried: boolean;
  /** An event automation's run: what happened (memory only). */
  event?: SystemEvent;
}

type Reason = 'late' | 'cap' | 'collapsed' | 'timeout' | 'error' | 'owner' | 'deleted' | 'restart' | 'cooldown';

/**
 * Runs due automations one at a time, through `AgentService.runScheduled` (owner turns always first), on the
 * scheduler's single timer. Nothing starts while the Mac sleeps or is locked; a quiet moment (camera, recording, full
 * screen) holds the queue, re-probed every minute, until it ends or the catch-up window passes. Every run leaves a row,
 * a card (text shown only, speech from templates) and an audit line with ids only.
 */
export class AutomationRunner {
  private agent: Pick<{ runScheduled(o: ScheduledParams): Promise<ScheduledResult> }, 'runScheduled'> | null = null;
  private readonly queue: Queued[] = [];
  /** Interrupted runs to try once more (memory only). */
  private readonly retries: (Omit<Queued, 'runId'> & { at: number })[] = [];
  private running: { item: Queued; controller: AbortController; dropped: boolean } | null = null;
  private readonly pausedBy = new Set<'sleep' | 'lock'>();
  /** Last accepted event per automation, and whether its cooldown already left a `missed` row. */
  private readonly lastEvent = new Map<string, { at: number; noted: boolean }>();
  private pumping = false;
  private closed = false;
  private quietTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly setTimer: typeof setTimeout;
  private readonly clearTimer: typeof clearTimeout;

  constructor(private readonly deps: RunnerDeps) {
    this.setTimer = deps.setTimer ?? setTimeout;
    this.clearTimer = deps.clearTimer ?? clearTimeout;
  }

  /** The agent exists (after `brain.init`): queued runs may start. */
  configure(agent: Pick<{ runScheduled(o: ScheduledParams): Promise<ScheduledResult> }, 'runScheduled'>): void {
    this.agent = agent;
    void this.pump();
  }

  /** A brain that stopped mid-way: a running run was interrupted; queued ones wait again. */
  start(): void {
    const { db } = this.deps;
    for (const r of pendingRuns(db)) {
      const item = { runId: r.id, automationId: r.automationId, scheduledAt: r.scheduledAt, retried: true };
      if (r.status === 'running') this.finish(item, 'interrupted', 'restart', null);
      // The event that queued it was in memory only: it never runs without it.
      else if (getAutomation(db, r.automationId)?.on) this.finish(item, 'missed', 'restart', null);
      else this.queue.push({ runId: r.id, automationId: r.automationId, scheduledAt: r.scheduledAt, retried: false });
    }
    void this.pump();
  }

  close(): void {
    this.closed = true;
    this.running?.controller.abort();
    if (this.quietTimer !== null) this.clearTimer(this.quietTimer);
    this.quietTimer = null;
  }

  /** The next time something is due (for the shared timer). */
  nextAt(): number | null {
    const times = [nextAutomationRunAt(this.deps.db), ...this.retries.map((r) => r.at)].filter((t): t is number => t !== null);
    return times.length > 0 ? Math.min(...times) : null;
  }

  /**
   * Due automations: missed runs collapse to the latest (the earlier ones recorded `missed` once), which is queued or
   * missed (`onDue`); the next run time moves forward. Due retries are queued. Never throws (timer callback).
   */
  due(now: number): void {
    const { db } = this.deps;
    const tz = this.deps.timeZone();
    const cfg = { catchupMs: this.catchupMs(), timeZone: tz };
    const missed: { item: Queued; a: AutomationRow }[] = [];
    const queued: Queued[] = [];
    const retries = this.retries.filter((x) => x.at <= now);
    try {
      db.raw.transaction(() => {
        for (const a of dueAutomations(db, now)) {
          const scheduled = a.nextRunAt!;
          let latest = scheduled;
          let next: number | null = null;
          try {
            latest = Math.max(scheduled, latestRunAtOrBefore(a, now, tz) ?? scheduled);
            next = nextRunAt(a, now, tz);
          } catch (e) {
            log.warn('automation schedule unreadable', { id: a.id, error: e instanceof Error ? e.name : 'unknown' });
          }
          updateAutomation(db, a.id, { nextRunAt: next }, now);
          if (latest > scheduled) this.record({ runId: randomUUID(), automationId: a.id, scheduledAt: scheduled, retried: false }, 'collapsed', now);
          const item: Queued = { runId: randomUUID(), automationId: a.id, scheduledAt: latest, retried: false };
          if (onDue(a, latest, now, cfg) === 'run') {
            insertRun(db, { id: item.runId, automationId: a.id, scheduledAt: latest, status: 'queued' });
            queued.push(item);
          } else {
            this.record(item, 'late', now);
            missed.push({ item, a });
          }
        }
        for (const r of retries) {
          const item: Queued = { runId: randomUUID(), automationId: r.automationId, scheduledAt: r.scheduledAt, retried: true, ...(r.event ? { event: r.event } : {}) };
          insertRun(db, { id: item.runId, automationId: r.automationId, scheduledAt: r.scheduledAt, status: 'queued' });
          queued.push(item);
        }
      })();
    } catch (e) {
      log.error('automations not checked', { error: e instanceof Error ? e.name : 'unknown' });
      return;
    }
    // Committed: memory follows the database.
    for (const r of retries) this.retries.splice(this.retries.indexOf(r), 1);
    this.queue.push(...queued);
    for (const { item, a } of missed) this.card(a, item.runId, 'missed', null);
    if (missed.length > 0 || queued.length > 0) this.deps.changed();
    void this.pump();
  }

  /**
   * Something happened: every active event automation waiting for it (or only `onlyId`) gets a run, at most one per
   * cooldown (later events dropped, one `missed` row per window). While asleep or locked events are dropped, except
   * the power ones and the calendar's (`CalendarSoon` decides those); their runs wait for the unlock. Never throws.
   */
  onEvent(ev: SystemEvent, onlyId?: string): void {
    if (this.closed || (this.pausedBy.size > 0 && ev.kind !== 'power' && ev.kind !== 'calendar_soon')) return;
    const { db } = this.deps;
    const now = this.deps.now();
    const raw = this.deps.settings.get('automations.event_cooldown_min');
    const cooldown = (typeof raw === 'number' && Number.isInteger(raw) && raw >= 1 && raw <= 1440 ? raw : DEFAULT_EVENT_COOLDOWN_MIN) * MIN;
    let queued = false;
    try {
      for (const a of listAutomations(db, 500)) {
        if (a.state !== 'active' || a.on === null || (onlyId !== undefined && a.id !== onlyId) || !matchEvent(a.on, ev)) continue;
        const last = this.lastEvent.get(a.id);
        const item: Queued = { runId: randomUUID(), automationId: a.id, scheduledAt: now, retried: false, event: ev };
        if (last && now - last.at < cooldown) {
          if (!last.noted) this.record(item, 'cooldown', now);
          last.noted = true;
          continue;
        }
        this.lastEvent.set(a.id, { at: now, noted: false });
        insertRun(db, { id: item.runId, automationId: a.id, scheduledAt: now, status: 'queued' });
        this.queue.push(item);
        queued = true;
      }
    } catch (e) {
      log.error('event automations not checked', { error: e instanceof Error ? e.name : 'unknown' });
      return;
    }
    if (queued) this.deps.changed();
    void this.pump();
  }

  /** Paused or deleted: its queued runs and retry are dropped; a running one is stopped. */
  drop(automationId: string): void {
    for (let i = this.queue.length - 1; i >= 0; i--) if (this.queue[i]!.automationId === automationId) this.queue.splice(i, 1);
    for (let i = this.retries.length - 1; i >= 0; i--) if (this.retries[i]!.automationId === automationId) this.retries.splice(i, 1);
    deleteQueuedRuns(this.deps.db, automationId);
    if (this.running?.item.automationId === automationId) {
      this.running.dropped = true;
      this.running.controller.abort();
    }
  }

  power(state: 'launch' | 'sleep' | 'wake' | 'lock' | 'unlock'): void {
    if (state === 'sleep' || state === 'lock') this.pausedBy.add(state);
    if (state === 'wake') this.pausedBy.delete('sleep');
    if (state === 'unlock') this.pausedBy.delete('lock');
    if (this.pausedBy.size === 0) void this.pump();
  }

  // --- internal ---------------------------------------------------------------------------

  private catchupMs(): number {
    const v = this.deps.settings.get('automations.catchup_h');
    return typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= 24 ? v * 3_600_000 : DEFAULT_CATCHUP_MS;
  }

  /** One run at a time, in order; stops while paused, without an agent, or during a quiet moment. */
  private async pump(): Promise<void> {
    if (this.pumping) return;
    this.pumping = true;
    try {
      while (!this.closed && this.agent && this.pausedBy.size === 0 && this.queue.length > 0) {
        const item = this.queue[0]!;
        const now = this.deps.now();
        const a = getAutomation(this.deps.db, item.automationId);
        if (!a || a.state !== 'active') {
          this.queue.shift();
          deleteQueuedRuns(this.deps.db, item.automationId);
          continue;
        }
        if (now - item.scheduledAt > this.catchupMs()) {
          this.queue.shift();
          this.finish(item, 'missed', 'late', null);
          this.card(a, item.runId, 'missed', null);
          continue;
        }
        if (runsStartedSince(this.deps.db, now - DAY) >= MAX_RUNS_PER_DAY) {
          this.queue.shift();
          this.finish(item, 'missed', 'cap', null);
          this.card(a, item.runId, 'missed', null);
          continue;
        }
        if (await this.quiet()) {
          this.armQuiet();
          return;
        }
        // The queue may have moved while the core answered (paused, deleted, asleep).
        if (this.queue[0] !== item || this.closed || this.pausedBy.size > 0) continue;
        this.queue.shift();
        await this.execute(item, a);
      }
    } catch (e) {
      log.error('automation run failed', { error: e instanceof Error ? e.name : 'unknown' });
    } finally {
      this.pumping = false;
    }
  }

  private async execute(item: Queued, a: AutomationRow): Promise<void> {
    const { db } = this.deps;
    const started = this.deps.now();
    updateRun(db, item.runId, { status: 'running', startedAt: started });
    const controller = new AbortController();
    const running = { item, controller, dropped: false };
    this.running = running;
    let timedOut = false;
    const timer = this.setTimer(() => {
      timedOut = true;
      controller.abort();
    }, RUN_TIMEOUT_MS);
    let res: ScheduledResult | null = null;
    try {
      res = await this.agent!.runScheduled({
        automationId: a.id,
        runId: item.runId,
        title: a.title,
        instruction: a.instruction,
        signal: controller.signal,
        ...(item.event ? { event: item.event } : {}),
      });
    } catch (e) {
      log.warn('automation turn failed', { error: e instanceof Error ? e.name : 'unknown' });
    } finally {
      this.clearTimer(timer);
      this.running = null;
    }
    const [status, reason]: [AutomationRunStatus, Reason | undefined] = running.dropped
      ? ['interrupted', 'deleted']
      : timedOut
        ? ['failed', 'timeout']
        : !res || res.status === 'failed'
          ? ['failed', 'error']
          : res.status === 'interrupted'
            ? ['interrupted', 'owner']
            : [res.waiting.length > 0 ? 'waiting_owner' : 'done', undefined];
    const result = res && res.text ? res.text : null;
    this.finish(item, status, reason, res, started);
    // The owner came first: one more try later, if still within the catch-up window.
    const retryAt = this.deps.now() + MIN_INTERVAL_MS;
    if (reason === 'owner' && !item.retried && retryAt - item.scheduledAt <= this.catchupMs()) {
      this.retries.push({ automationId: a.id, scheduledAt: item.scheduledAt, retried: true, at: retryAt, ...(item.event ? { event: item.event } : {}) });
      this.deps.rearm();
    } else if (reason !== 'deleted' && !this.closed) this.card(a, item.runId, status, result);
    this.deps.changed();
  }

  /** A run that never started (missed): its row, ended now, and its audit line. */
  private record(item: Queued, reason: Reason, now: number): void {
    insertRun(this.deps.db, { id: item.runId, automationId: item.automationId, scheduledAt: item.scheduledAt, status: 'missed', endedAt: now });
    this.audit(item, 'missed', reason, 0, 0);
  }

  private finish(item: Queued, status: AutomationRunStatus, reason: Reason | undefined, res: ScheduledResult | null, started?: number): void {
    const now = this.deps.now();
    updateRun(this.deps.db, item.runId, {
      status,
      endedAt: now,
      result: res && res.text ? res.text : null,
      speechUnsafe: res?.speechUnsafe ?? false,
      localOnly: res?.localOnly ?? false,
      conversationId: res?.conversationId ?? null,
    });
    this.audit(item, status, reason, res?.waiting.length ?? 0, started === undefined ? 0 : now - started);
  }

  /** Ids, status codes and counts only: never the title, the instruction or the result. */
  private audit(item: Queued, status: AutomationRunStatus, reason: Reason | undefined, waiting: number, durationMs: number): void {
    appendAudit(this.deps.db, {
      actor: 'system',
      action: 'automation.run',
      payload: { id: item.automationId, runId: item.runId, status, ...(reason ? { reason } : {}), waiting, durationMs },
    });
  }

  /**
   * The run's card: the result shown as plain text, spoken only through a template naming the owner's title. Needs
   * the owner (waiting, failed): always shown, and spoken; otherwise per `automations.notify` (default a card).
   */
  private card(a: AutomationRow, runId: string, status: AutomationRunStatus, result: string | null): void {
    const important = status === 'waiting_owner' || status === 'failed';
    const raw = this.deps.settings.get('automations.notify');
    const notify = raw === 'voice' || raw === 'recap' ? raw : 'bubble';
    if (!important && notify === 'recap') return;
    const card: Alert = {
      id: cardId('automation:', runId),
      type: 'automation',
      title: Array.from(`« ${cleanText(a.title)} »`).slice(0, 200).join(''),
      body: this.cardBody(a, runId, result),
      at: this.deps.now(),
      late: false,
      reminderId: null,
      recapId: null,
      automationId: a.id,
      actions: status === 'done' ? ['open_panel', 'dismiss'] : ['open_panel', 'run_now', 'dismiss'],
    };
    const spoken = important || notify === 'voice' ? spokenFor(status, a.title) : null;
    void this.deps.deliver.automation({ card, spoken });
  }

  /** The result as plain text; an automation that sends says first whether its send went out. */
  private cardBody(a: AutomationRow, runId: string, result: string | null): string | null {
    const text = result ? Array.from(cleanText(result)).slice(0, 500).join('') : null;
    if (!a.sends) return text;
    const line = runSent(this.deps.db, runId) ? AUTOMATION_SEND_FR.sent : AUTOMATION_SEND_FR.waiting;
    return text ? `${line} ${text}` : line;
  }

  /** `system.quiet`: camera, recording or full screen; a failed probe does not hold the run. */
  private async quiet(): Promise<boolean> {
    if (this.deps.settings.get('notify.auto_quiet') === false) return false;
    try {
      const q = await this.deps.core.request('system.quiet', {}, { timeoutMs: QUIET_PROBE_TIMEOUT_MS });
      return q.cameraInUse || q.recordingApp !== null || q.fullscreen;
    } catch (e) {
      log.warn('quiet probe failed', { error: e instanceof Error ? e.name : 'unknown' });
      return false;
    }
  }

  private armQuiet(): void {
    if (this.quietTimer !== null || this.closed) return;
    this.quietTimer = this.setTimer(() => {
      this.quietTimer = null;
      void this.pump();
    }, QUIET_REPROBE_MS);
  }
}

/** The template of a status; the generic phrase when the title looks like an injection. */
function spokenFor(status: AutomationRunStatus, title: string): string {
  if (detectSuspicious(title).length > 0) return AUTOMATION_GENERIC_FR;
  const t = cleanText(title);
  switch (status) {
    case 'done':
      return AUTOMATION_DONE_FR(t);
    case 'waiting_owner':
      return AUTOMATION_WAITING_FR(t);
    case 'failed':
      return AUTOMATION_FAILED_FR(t);
    case 'missed':
    case 'interrupted':
      return AUTOMATION_MISSED_FR(t);
  }
}
