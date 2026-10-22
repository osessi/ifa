import {
  UNMUTABLE_CATEGORIES,
  dailyEventSchema,
  type Alert,
  type Automation,
  type AutomationSchedule,
  type DailyEvent,
  type EventCondition,
  type DndState,
  type RecapEntry,
  type Reminder,
} from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';

/** Daily state of a window: the alert cards (newest first), whether the panel must refetch, do-not-disturb. */
export interface DailyUiState {
  alerts: Alert[];
  stale: boolean;
  dnd: DndState | null;
}

export const INITIAL_DAILY: DailyUiState = { alerts: [], stale: false, dnd: null };
export const MAX_VISIBLE_ALERTS = 3;
/** Cards kept behind the visible ones, so closing one brings the previous back. */
const MAX_KEPT_ALERTS = 20;

/** `daily-event` payload as relayed by the core, checked again here. */
export function parseDailyEvent(payload: unknown): DailyEvent | null {
  const parsed = dailyEventSchema.safeParse(payload);
  return parsed.success ? parsed.data : null;
}

export function reduceDaily(state: DailyUiState, ev: DailyEvent): DailyUiState {
  switch (ev.kind) {
    case 'alert': {
      const { alert } = ev;
      // One card per reminder: a later alert of the same reminder replaces it.
      const rest = state.alerts.filter(
        (a) => a.id !== alert.id && (alert.reminderId === null || a.reminderId !== alert.reminderId),
      );
      return { ...state, alerts: [alert, ...rest].slice(0, MAX_KEPT_ALERTS) };
    }
    case 'alert_closed':
      return { ...state, alerts: state.alerts.filter((a) => a.id !== ev.id) };
    case 'panel_changed':
    case 'recap_ready':
      return { ...state, stale: true };
    case 'dnd':
      return { ...state, dnd: ev.dnd };
  }
}

export const visibleAlerts = (state: DailyUiState): Alert[] => state.alerts.slice(0, MAX_VISIBLE_ALERTS);

export type SnoozeKey = '10m' | '1h' | 'evening' | 'tomorrow';
export interface SnoozeChoice {
  key: SnoozeKey;
  /** When the reminder rings again (local clock). */
  at: number;
  /** `reminders.act {action:'snooze', minutes}`, rounded up. */
  minutes: number;
}

/** « Plus tard »: 10 min, 1 h, this evening 18:00 (tomorrow once past), tomorrow 9:00. */
export function snoozeChoices(now: Date): SnoozeChoice[] {
  const t = now.getTime();
  const atHour = (dayOffset: number, hour: number) =>
    new Date(now.getFullYear(), now.getMonth(), now.getDate() + dayOffset, hour, 0, 0, 0).getTime();
  const evening = atHour(0, 18) > t ? atHour(0, 18) : atHour(1, 18);
  const choice = (key: SnoozeKey, at: number): SnoozeChoice => ({
    key,
    at,
    minutes: Math.max(1, Math.ceil((at - t) / 60_000)),
  });
  return [
    choice('10m', t + 10 * 60_000),
    choice('1h', t + 60 * 60_000),
    choice('evening', evening),
    choice('tomorrow', atHour(1, 9)),
  ];
}

export type DndKey = 'off' | 'hour' | 'evening' | 'tomorrow';

/**
 * « Ne pas déranger » choices: off, one hour, this evening (18:00, or midnight once past), tomorrow 9:00.
 * shortcut: « jusqu’à demain » ends at 9:00; follow the day start time once it is a setting the panel can read.
 */
export function dndChoices(now: Date): { key: DndKey; until: number | null }[] {
  const atHour = (dayOffset: number, hour: number) =>
    new Date(now.getFullYear(), now.getMonth(), now.getDate() + dayOffset, hour, 0, 0, 0).getTime();
  const t = now.getTime();
  return [
    { key: 'off', until: null },
    { key: 'hour', until: t + 3_600_000 },
    { key: 'evening', until: atHour(0, 18) > t ? atHour(0, 18) : atHour(1, 0) },
    { key: 'tomorrow', until: atHour(1, 9) },
  ];
}

/**
 * The choice a manual do-not-disturb `until` came from (any other end counts as « 1 heure »); `off`
 * once past. After midnight, a « demain » chosen yesterday (ending at 9:00 today) still reads as itself.
 */
export function dndChoiceOf(until: number | null | undefined, now: Date): DndKey {
  if (until == null || until <= now.getTime()) return 'off';
  const todayNine = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 9).getTime();
  if (until === todayNine) return 'tomorrow';
  const named = dndChoices(now).find((c) => (c.key === 'evening' || c.key === 'tomorrow') && c.until === until);
  return named?.key ?? 'hour';
}

/** Do-not-disturb is on right now (manual or a quiet moment): the orb shows its moon. */
export const dndActive = (dnd: DndState | null, now: number): boolean =>
  !!dnd && (dnd.auto != null || (dnd.until != null && dnd.until > now));

/**
 * The setting that makes an unavailable recap source work again (a settings anchor), or `null`
 * when nothing needs changing (busy, offline, a failed read: Ifa tries again by itself).
 */
export function unavailableFix(sourceId: string, reason: string | null): string | null {
  switch (reason) {
    case 'no_home_city':
      return 'daily.you';
    case 'permission':
      return sourceId === 'calendar' ? 'daily.calendar' : 'screen.permissions';
    case 'needs_screen_control':
      return 'screen.permissions';
    case 'screen_off':
      return 'screen.task_apps';
    case 'refused':
      return 'privacy.sensitive_apps';
    default:
      return null;
  }
}

/** Panel order: ringing reminders first, then by due time. */
export const panelReminders = (items: readonly Reminder[]): Reminder[] =>
  [...items].sort((a, b) => Number(b.state === 'ringing') - Number(a.state === 'ringing') || a.dueAt - b.dueAt);

export type MuteChoice = 'sender' | 'category' | 'source';

/**
 * How broad a « Ne plus m’en parler » rule may be for a recap entry: never for Ifa's own items, and never a whole
 * important category (the brain refuses both too).
 */
export function muteChoices(e: RecapEntry): MuteChoice[] {
  if (e.sourceId === 'ifa' || e.category === 'reminder' || e.category === 'task') return [];
  return [
    ...(e.from ? (['sender'] as const) : []),
    ...(UNMUTABLE_CATEGORIES.has(e.category) ? [] : (['category'] as const)),
    'source' as const,
  ];
}

// --- Automations -----------------------------------------------------------------------

const A = fr.daily.panel.automations;
const words = (xs: string[]) => (xs.length <= 1 ? (xs[0] ?? '') : `${xs.slice(0, -1).join(', ')}${A.and}${xs.at(-1)}`);
const time = new Intl.DateTimeFormat('fr-FR', { hour: '2-digit', minute: '2-digit' });

/** « tous les jours à 18:00 », « chaque lundi et jeudi à 09:00 », « le 22/10/2026 à 07:30 ». */
export function automationWhen(s: AutomationSchedule): string {
  const times = words(s.times);
  const r = s.repeat;
  if (r === null) return fmt(A.once, { date: (s.date ?? '').split('-').reverse().join('/'), times });
  const n = r.interval;
  switch (r.freq) {
    case 'daily':
      return n === 1 ? fmt(A.daily, { times }) : fmt(A.everyNDays, { n, times });
    case 'weekly': {
      const days = words((r.byWeekday ?? []).map((w) => A.weekdays[w]));
      return n === 1 ? fmt(A.weekly, { days, times }) : fmt(A.everyNWeeks, { n, days, times });
    }
    case 'monthly':
      if (n !== 1) return fmt(A.everyNMonths, { n, times });
      return s.date ? fmt(A.monthly, { day: Number(s.date.slice(8)), times }) : fmt(A.monthlyNoDay, { times });
    case 'yearly':
      return n === 1 ? fmt(A.yearly, { times }) : fmt(A.everyNYears, { n, times });
  }
}

/** Feminine kinds take « importante ». Mirrors the brain's `CONDITION_FR`. */
const FEMININE_NOTICES = new Set(['calendar']);

/** « quand un mail de « comptable » arrive », « quand vous ouvrez Figma », « au réveil du Mac »… */
export function automationCondition(on: EventCondition): string {
  const O = A.on;
  switch (on.kind) {
    case 'notice': {
      const kinds: Record<string, string> = O.noticeKinds;
      const labels: Record<string, string> = fr.daily.sources;
      const known = Object.hasOwn(kinds, on.source);
      const fem = !known || FEMININE_NOTICES.has(on.source);
      return fmt(O.notice, {
        what: known ? kinds[on.source]! : fmt(O.noticeOther, { source: Object.hasOwn(labels, on.source) ? labels[on.source]! : on.source }),
        important: on.importantOnly ? (fem ? O.importantFem : O.important) : '',
        from: on.from ? fmt(O.noticeFrom, { from: on.from }) : '',
      });
    }
    case 'app_opened':
      return fmt(O.appOpened, { app: on.name ?? on.bundleId });
    case 'power':
      return O.power[on.state];
    case 'file_added':
      return fmt(O.fileAdded, {
        pattern: on.pattern ? fmt(O.pattern, { pattern: on.pattern }) : '',
        folder: on.folder.replace(/\/+$/, '').split('/').at(-1) || on.folder,
      });
    case 'calendar_soon':
      return fmt(O.calendarSoon, { n: on.minutesBefore, title: on.titleMatch ? fmt(O.titleMatch, { title: on.titleMatch }) : '' });
  }
}

export type AutomationAction = 'pause' | 'resume' | 'delete' | 'run_now';

/** After the last run of an automation that sends: whether its send went out or waits for the owner. */
const sendStatus = (a: Automation): string => (a.lastRun?.sent === undefined ? '' : ` · ${a.lastRun.sent ? A.sendSent : A.sendWaiting}`);

/** What a panel row shows (plain text only) and the buttons it offers. */
export function automationRow(a: Automation): { when: string; state: string; last: string | null; sends: string | null; actions: AutomationAction[] } {
  return {
    when: a.schedule ? automationWhen(a.schedule) : a.on ? automationCondition(a.on) : '',
    state: A.state[a.state],
    last: a.lastRun ? fmt(A.last, { status: A.status[a.lastRun.status], time: time.format(a.lastRun.at) }) : null,
    sends: a.sends ? (a.sends.revoked ? A.sendWaiting : fmt(A.sends, { recipient: a.sends.recipient, app: a.sends.app }) + sendStatus(a)) : null,
    actions: [a.state === 'active' ? 'pause' : 'resume', 'run_now', 'delete'],
  };
}

/** The one command a panel or card button calls (the core checks the window and the action again). */
export const automationActArgs = (id: string, action: AutomationAction): ['automation_act', { id: string; action: AutomationAction }] => [
  'automation_act',
  { id, action },
];

/** The stored notice behind a notice card (`notice:<id>`), else null. */
export const noticeIdOf = (alert: Alert): string | null =>
  alert.type === 'notice' && /^notice:[A-Za-z0-9_-]{1,48}$/.test(alert.id) ? alert.id.slice('notice:'.length) : null;
