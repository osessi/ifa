import { UNMUTABLE_CATEGORIES, dailyEventSchema, type Alert, type DailyEvent, type DndState, type RecapEntry, type Reminder } from '@ifa/protocol';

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
