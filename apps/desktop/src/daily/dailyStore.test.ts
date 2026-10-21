import { describe, expect, it } from 'vitest';
import type { Alert, DailyEvent, RecapEntry, Reminder } from '@ifa/protocol';
import {
  INITIAL_DAILY,
  muteChoices,
  parseDailyEvent,
  panelReminders,
  reduceDaily,
  snoozeChoices,
  visibleAlerts,
  type DailyUiState,
} from './dailyStore';

const alert = (id: string, extra: Partial<Alert> = {}): Alert => ({
  id,
  type: 'reminder',
  title: `Rappel ${id}`,
  body: null,
  at: 1_000,
  late: false,
  reminderId: id.replace('reminder:', ''),
  recapId: null,
  actions: ['done', 'snooze', 'dismiss'],
  ...extra,
});

const run = (events: DailyEvent[], from: DailyUiState = INITIAL_DAILY) => events.reduce(reduceDaily, from);

describe('reduceDaily', () => {
  it('stack of 4 alerts shows the 3 newest, newest first', () => {
    const s = run(['a', 'b', 'c', 'd'].map((id) => ({ kind: 'alert', alert: alert(`reminder:${id}`) })));
    expect(visibleAlerts(s).map((a) => a.id)).toEqual(['reminder:d', 'reminder:c', 'reminder:b']);
  });

  it('closing a visible card brings the hidden one back', () => {
    const s = run([
      ...['a', 'b', 'c', 'd'].map((id): DailyEvent => ({ kind: 'alert', alert: alert(`reminder:${id}`) })),
      { kind: 'alert_closed', id: 'reminder:d', reason: 'done' },
    ]);
    expect(visibleAlerts(s).map((a) => a.id)).toEqual(['reminder:c', 'reminder:b', 'reminder:a']);
  });

  it('a later alert of the same reminder replaces its card (superseded)', () => {
    const s = run([
      { kind: 'alert', alert: alert('reminder:a', { type: 'prealert' }) },
      { kind: 'alert', alert: alert('reminder:b') },
      { kind: 'alert', alert: alert('reminder:a', { type: 'followup' }) },
    ]);
    expect(s.alerts.map((a) => [a.id, a.type])).toEqual([
      ['reminder:a', 'followup'],
      ['reminder:b', 'reminder'],
    ]);
  });

  it('alert_closed removes the card', () => {
    const s = run([
      { kind: 'alert', alert: alert('reminder:a') },
      { kind: 'alert_closed', id: 'reminder:a', reason: 'superseded' },
    ]);
    expect(s.alerts).toEqual([]);
  });

  it('panel_changed and recap_ready mark the snapshot stale; dnd updates the header', () => {
    expect(run([{ kind: 'panel_changed' }]).stale).toBe(true);
    expect(run([{ kind: 'recap_ready', recapId: 'r1' }]).stale).toBe(true);
    const dnd = { until: 5_000, auto: null };
    expect(run([{ kind: 'dnd', dnd }]).dnd).toEqual(dnd);
  });

  it('keeps a bounded stack', () => {
    const s = run(Array.from({ length: 40 }, (_, i): DailyEvent => ({ kind: 'alert', alert: alert(`notice:${i}`) })));
    expect(s.alerts.length).toBeLessThanOrEqual(20);
    expect(s.alerts[0]!.id).toBe('notice:39');
  });
});

describe('parseDailyEvent', () => {
  it('accepts a valid event and refuses anything else', () => {
    expect(parseDailyEvent({ kind: 'panel_changed' })).toEqual({ kind: 'panel_changed' });
    expect(parseDailyEvent({ kind: 'alert', alert: { id: 'x' } })).toBeNull();
    expect(parseDailyEvent('nope')).toBeNull();
  });
});

describe('snooze_choices_compute_epochs', () => {
  const at = (d: Date) => d.getTime();
  it('before 18:00, « ce soir » is today 18:00', () => {
    const now = new Date(2026, 9, 21, 14, 30);
    const c = snoozeChoices(now);
    expect(c.map((x) => x.key)).toEqual(['10m', '1h', 'evening', 'tomorrow']);
    expect(c[0]!.at).toBe(at(now) + 10 * 60_000);
    expect(c[1]!.at).toBe(at(now) + 60 * 60_000);
    expect(c[2]!.at).toBe(at(new Date(2026, 9, 21, 18, 0)));
    expect(c[3]!.at).toBe(at(new Date(2026, 9, 22, 9, 0)));
  });

  it('after 18:00, « ce soir » becomes tomorrow 18:00', () => {
    const c = snoozeChoices(new Date(2026, 9, 21, 19, 5));
    expect(c[2]!.at).toBe(at(new Date(2026, 9, 22, 18, 0)));
    expect(c[2]!.key).toBe('evening');
  });

  it('at the end of the month, tomorrow rolls over', () => {
    const c = snoozeChoices(new Date(2026, 9, 31, 23, 0));
    expect(c[3]!.at).toBe(at(new Date(2026, 10, 1, 9, 0)));
  });

  it('every choice is a whole number of minutes from now', () => {
    const now = new Date(2026, 9, 21, 14, 30, 42);
    for (const c of snoozeChoices(now)) {
      expect(Number.isInteger(c.minutes)).toBe(true);
      expect(c.minutes).toBeGreaterThanOrEqual(1);
      expect(now.getTime() + c.minutes * 60_000).toBeGreaterThanOrEqual(c.at);
    }
  });
});

const reminder = (id: string, dueAt: number, state: Reminder['state'] = 'scheduled'): Reminder => ({
  id,
  title: id,
  dueAt,
  localTime: '2026-10-21T10:00',
  recurrence: null,
  prealertMin: 5,
  channel: 'bubble',
  state,
  late: false,
  repeats: 0,
  createdBy: 'user',
  taskId: null,
});

describe('panel_lists_ringing_first', () => {
  it('ringing reminders come first, then by due time', () => {
    const list = panelReminders([
      reminder('later', 3_000),
      reminder('ring-late', 2_000, 'ringing'),
      reminder('soon', 1_000),
      reminder('ring-early', 500, 'ringing'),
    ]);
    expect(list.map((r) => r.id)).toEqual(['ring-early', 'ring-late', 'soon', 'later']);
  });
});

describe('muteChoices', () => {
  const entry = (category: RecapEntry['category'], extra: Partial<RecapEntry> = {}): RecapEntry => ({
    id: 'e1',
    sourceId: 'gmail',
    category,
    title: 't',
    from: 'Paul',
    at: 0,
    detail: null,
    ...extra,
  });

  it('never_offers_a_category_mute_for_important_categories', () => {
    for (const c of ['client', 'quote', 'invoice', 'proposal', 'awaiting_reply', 'urgent', 'event', 'other'] as const) {
      expect(muteChoices(entry(c)), c).toEqual(['sender', 'source']);
    }
    expect(muteChoices(entry('newsletter'))).toEqual(['sender', 'category', 'source']);
    expect(muteChoices(entry('prospecting', { from: null }))).toEqual(['category', 'source']);
  });

  it('offers_nothing_for_ifa_items', () => {
    expect(muteChoices(entry('reminder', { sourceId: 'ifa', from: null }))).toEqual([]);
    expect(muteChoices(entry('task', { sourceId: 'ifa' }))).toEqual([]);
  });
});
