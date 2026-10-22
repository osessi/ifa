import { createHash } from 'node:crypto';
import type { EventCondition } from '@ifa/protocol';
import { EVENT_TURN_FR } from '../agent/prompts.fr.js';
import { calendarChoices } from '../daily/recap/calendar.js';
import type { RecapItem } from '../daily/recap/types.js';
import type { Notice } from '../daily/notices.js';
import { cleanText, type AutomationRow } from '../daily/repo.js';
import { wrapUntrusted } from '../legba/untrusted.js';
import { log } from '../log.js';
import { currentOs, pathKey } from '../platform.js';
import { fold } from '../tools/reminders.js';
import type { CoreClient, SettingsReader } from '../tools/types.js';

// Event automations: what happened (a notice, an app brought to the front, the Mac waking, a new file, a calendar
// event coming up) and which automations it starts. Every event's content is external: it reaches the turn wrapped
// as untrusted data, so the turn is tainted and its side effects wait for the owner.

export type SystemEvent =
  | { kind: 'notice'; notice: Notice }
  | { kind: 'app_opened'; bundleId: string; at: number; ownAction: boolean }
  | { kind: 'power'; state: 'wake' | 'unlock' | 'launch'; at: number }
  | { kind: 'file_added'; folder: string; name: string; at: number; ownAction: boolean }
  | { kind: 'calendar_soon'; eventKey: string; title: string; location: string | null; startAt: number; origin: CalendarOrigin };

/** Where a calendar event was read: the macOS calendar, or Google Agenda on screen (each with its own policy). */
export type CalendarOrigin = 'calendar' | 'google_calendar_web';

/** Glob on a file name: `*` and `?` only, case- and accent-insensitive; no pattern matches everything. */
export function nameMatches(glob: string | null, name: string): boolean {
  if (glob === null) return true;
  const g = Array.from(fold(glob));
  const n = Array.from(fold(name));
  // Classic two-pointer match with backtracking on the last `*`.
  let gi = 0;
  let ni = 0;
  let star = -1;
  let mark = 0;
  while (ni < n.length) {
    if (gi < g.length && (g[gi] === '?' || g[gi] === n[ni])) {
      gi++;
      ni++;
    } else if (gi < g.length && g[gi] === '*') {
      star = gi++;
      mark = ni;
    } else if (star >= 0) {
      gi = star + 1;
      ni = ++mark;
    } else return false;
  }
  while (gi < g.length && g[gi] === '*') gi++;
  return gi === g.length;
}

/** Folder paths compare under the OS's `pathKey` (case-insensitive on macOS and Windows), without a trailing separator. */
export const sameFolder = (a: string, b: string) => {
  const os = currentOs();
  const key = (p: string) => pathKey(os, p).replace(os === 'windows' ? /\\+$/ : /\/+$/, '');
  return key(a) === key(b);
};

/** Whether `ev` is what `cond` waits for (a calendar event's timing is `CalendarSoon`'s). Ifa's own doings never match. */
export function matchEvent(cond: EventCondition, ev: SystemEvent): boolean {
  switch (cond.kind) {
    case 'notice': {
      if (ev.kind !== 'notice') return false;
      const n = ev.notice;
      if (n.source === 'ifa' || n.source !== cond.source) return false;
      if (cond.importantOnly && n.importance !== 'important') return false;
      return cond.from === null || (n.sender !== null && fold(cleanText(n.sender)).includes(fold(cond.from)));
    }
    case 'app_opened':
      return ev.kind === 'app_opened' && !ev.ownAction && ev.bundleId.toLowerCase() === cond.bundleId.toLowerCase();
    case 'power':
      return ev.kind === 'power' && ev.state === cond.state;
    case 'file_added':
      return ev.kind === 'file_added' && !ev.ownAction && sameFolder(ev.folder, cond.folder) && nameMatches(cond.pattern, ev.name);
    case 'calendar_soon':
      return ev.kind === 'calendar_soon' && (cond.titleMatch === null || fold(ev.title).includes(fold(cond.titleMatch)));
  }
}

/** The turn's text and the source of its untrusted part (null: the event carries no external text). */
export function eventTurn(title: string, instruction: string, ev: SystemEvent): { text: string; source: string | null } {
  const head = EVENT_TURN_FR(title, instruction);
  const wrap = (source: string, content: unknown) => ({ text: `${head}\n${wrapUntrusted({ source, content: JSON.stringify(content) }).text}`, source });
  switch (ev.kind) {
    case 'notice':
      return wrap(ev.notice.source, { sender: ev.notice.sender, title: ev.notice.title, at: ev.notice.at });
    case 'file_added':
      return wrap('filename', { folder: ev.folder, name: ev.name });
    case 'calendar_soon':
      return wrap(ev.origin, { title: ev.title, location: ev.location, startAt: ev.startAt });
    default:
      return { text: head, source: null };
  }
}

/** Folders the core watches at most (`events.watch`). */
export const MAX_WATCHED_FOLDERS = 8;

export interface WatchAnswer {
  path: string;
  ok: boolean;
  reason?: string;
}

/** Fans system events out to the automations and keeps the core's watch list in step with the active ones. */
export class EventHub {
  /** The lists last sent: the same lists are not sent again. */
  private sent = JSON.stringify({ apps: [], folders: [] });

  constructor(
    private readonly deps: {
      runner: { onEvent(ev: SystemEvent, onlyId?: string): void };
      core: CoreClient;
      listActive(): AutomationRow[];
    },
  ) {}

  emit(ev: SystemEvent): void {
    try {
      this.deps.runner.onEvent(ev);
    } catch (e) {
      log.error('event not dispatched', { error: e instanceof Error ? e.name : 'unknown' });
    }
  }

  /**
   * `events.watch` with the apps and folders of the active event automations, and `extra` (a folder being checked
   * for a new automation). Answers per folder, in order; null if the core did not answer.
   */
  async refreshWatch(extra?: string): Promise<WatchAnswer[] | null> {
    const apps = new Set<string>();
    const folders: string[] = [];
    for (const { on } of this.deps.listActive()) {
      if (on?.kind === 'app_opened') apps.add(on.bundleId);
      if (on?.kind === 'file_added' && !folders.some((f) => sameFolder(f, on.folder))) folders.push(on.folder);
    }
    if (extra !== undefined) folders.push(extra);
    const params = { apps: [...apps].slice(0, 16), folders: folders.slice(0, MAX_WATCHED_FOLDERS) };
    const key = JSON.stringify(params);
    if (extra === undefined && key === this.sent) return [];
    try {
      const r = await this.deps.core.request('events.watch', params);
      this.sent = key;
      return r.folders;
    } catch (e) {
      log.warn('events not watched', { error: e instanceof Error ? e.name : 'unknown' });
      return null;
    }
  }
}

const MIN = 60_000;
const HOUR = 60 * MIN;
/** Events read ahead. */
export const CALENDAR_AHEAD_MS = 24 * HOUR;
/** The macOS calendar is read again at most this often (and on wake, unlock or a new automation). */
export const CALENDAR_REFRESH_MS = 3 * HOUR;
const CALENDAR_READ_MAX = 100;

interface Upcoming {
  origin: CalendarOrigin;
  eventKey: string;
  title: string;
  location: string | null;
  startAt: number;
}

const eventKey = (id: string, start: number) => createHash('sha256').update(`${id}\n${start}`).digest('hex').slice(0, 32);

/**
 * « N minutes before each event »: the next 24 h of the calendar the owner chose, kept in memory only, give the shared
 * timer its next instant. Each (automation, event) fires once; an event moved or cancelled before its time is dropped
 * at the next read; a time missed while asleep still fires on wake if the event has not started.
 */
export class CalendarSoon {
  private events: Upcoming[] = [];
  private web: Upcoming[] = [];
  private readonly fired = new Set<string>();
  private readAt = -Infinity;

  constructor(
    private readonly deps: {
      core: CoreClient;
      settings: SettingsReader;
      policy: (source: string) => 'online' | 'local' | 'refuse';
      now: () => number;
      listActive(): AutomationRow[];
    },
  ) {}

  private active(): (AutomationRow & { on: Extract<EventCondition, { kind: 'calendar_soon' }> })[] {
    return this.deps.listActive().filter((a): a is AutomationRow & { on: Extract<EventCondition, { kind: 'calendar_soon' }> } => a.on?.kind === 'calendar_soon');
  }

  /** The settings allow it: a calendar chosen and its policy not `refuse`. */
  allowed(): boolean {
    const choices = calendarChoices(this.deps.settings);
    if (this.deps.policy('calendar') === 'refuse') return false;
    return choices.has('macos') || (choices.has('google_web') && this.deps.policy('google_calendar_web') !== 'refuse');
  }

  /** `allowed`, and macOS granted access when the native calendar is the only one (never asked from here). */
  async available(): Promise<boolean> {
    if (!this.allowed()) return false;
    const choices = calendarChoices(this.deps.settings);
    if (choices.has('google_web') && this.deps.policy('google_calendar_web') !== 'refuse') return true;
    try {
      return (await this.deps.core.request('calendar.status', {})).status === 'granted';
    } catch {
      return false;
    }
  }

  /** Reads the native calendar ahead (at most every 3 h unless `force`); never asks for access. */
  async refresh(force = false): Promise<void> {
    const now = this.deps.now();
    if (this.active().length === 0) {
      this.events = [];
      return;
    }
    if (!force && now - this.readAt < CALENDAR_REFRESH_MS) return;
    this.readAt = now;
    const choices = calendarChoices(this.deps.settings);
    if (!choices.has('macos') || this.deps.policy('calendar') === 'refuse') {
      this.events = [];
      return;
    }
    try {
      if ((await this.deps.core.request('calendar.status', {})).status !== 'granted') {
        this.events = [];
        return;
      }
      const { events } = await this.deps.core.request('calendar.events', { from: now, to: now + CALENDAR_AHEAD_MS, limit: CALENDAR_READ_MAX });
      this.events = events
        .filter((e) => !e.allDay && e.start > now)
        .map((e) => ({ origin: 'calendar' as const, eventKey: eventKey(e.id, e.start), title: e.title, location: e.location, startAt: e.start }));
      this.prune();
    } catch (e) {
      // A failed read keeps what was known (the next read tries again).
      log.warn('calendar not read ahead', { error: e instanceof Error ? e.name : 'unknown' });
    }
  }

  /** Google Agenda read on screen by the recap: its events are the only ones known (no screen read of its own). */
  ingestWeb(items: RecapItem[]): void {
    const now = this.deps.now();
    this.web = items
      .filter((i) => i.kind === 'event' && i.at > now && i.at <= now + CALENDAR_AHEAD_MS)
      .map((i) => ({ origin: 'google_calendar_web' as const, eventKey: eventKey(i.externalId, i.at), title: i.subject ?? i.text, location: null, startAt: i.at }));
    this.prune();
  }

  private upcoming(): Upcoming[] {
    const choices = calendarChoices(this.deps.settings);
    const ok = (origin: CalendarOrigin) => this.deps.policy(origin) !== 'refuse';
    return [...(choices.has('macos') && ok('calendar') ? this.events : []), ...(choices.has('google_web') && ok('google_calendar_web') ? this.web : [])];
  }

  /** Fired keys of events no longer known are forgotten (moved or cancelled). */
  private prune(): void {
    const keys = new Set(this.upcoming().map((e) => e.eventKey));
    for (const k of this.fired) if (!keys.has(k.slice(k.indexOf(':') + 1))) this.fired.delete(k);
  }

  private pairs(): { a: AutomationRow; ev: Upcoming; fireAt: number }[] {
    const out: { a: AutomationRow; ev: Upcoming; fireAt: number }[] = [];
    const events = this.upcoming();
    for (const a of this.active()) {
      for (const ev of events) {
        if (this.fired.has(`${a.id}:${ev.eventKey}`)) continue;
        if (a.on.titleMatch !== null && !fold(ev.title).includes(fold(a.on.titleMatch))) continue;
        out.push({ a, ev, fireAt: ev.startAt - a.on.minutesBefore * MIN });
      }
    }
    return out;
  }

  /** The next fire time for the shared timer (null: none). */
  nextAt(): number | null {
    let best: number | null = null;
    for (const p of this.pairs()) if (best === null || p.fireAt < best) best = p.fireAt;
    return best;
  }

  /** What fires now; a time passed while the Mac slept fires only before the event starts. */
  due(now: number): { automationId: string; event: SystemEvent }[] {
    const out: { automationId: string; event: SystemEvent }[] = [];
    for (const { a, ev, fireAt } of this.pairs()) {
      if (fireAt > now) continue;
      this.fired.add(`${a.id}:${ev.eventKey}`);
      if (now >= ev.startAt) continue;
      out.push({ automationId: a.id, event: { kind: 'calendar_soon', eventKey: ev.eventKey, title: ev.title, location: ev.location, startAt: ev.startAt, origin: ev.origin } });
    }
    return out;
  }
}
