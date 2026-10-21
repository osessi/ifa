import { describe, expect, it } from 'vitest';
import {
  agentEventSchema,
  brainNotifications,
  coreMethods,
  dailyEventSchema,
  methods,
  notifications,
  panelSnapshotSchema,
  recapEntrySchema,
  recurrenceSchema,
  reminderSchema,
} from '../src/index';

const DAY = 86_400_000;

const reminder = {
  id: 'r1',
  title: 'Appeler le comptable',
  dueAt: 1_700_000_000_000,
  localTime: '2026-10-21T15:00',
  recurrence: null,
  prealertMin: 5,
  channel: 'both',
  state: 'scheduled',
  late: false,
  repeats: 0,
  createdBy: 'user',
  taskId: null,
};

describe('daily protocol', () => {
  it('recurrence_weekly_requires_weekday', () => {
    expect(recurrenceSchema.safeParse({ freq: 'weekly', interval: 1 }).success).toBe(false);
    expect(recurrenceSchema.safeParse({ freq: 'weekly', interval: 1, byWeekday: [] }).success).toBe(false);
    expect(recurrenceSchema.safeParse({ freq: 'weekly', interval: 1, byWeekday: ['mo', 'we'] }).success).toBe(true);
    // Weekdays belong to weekly recurrences only.
    expect(recurrenceSchema.safeParse({ freq: 'daily', interval: 1, byWeekday: ['mo'] }).success).toBe(false);
    expect(recurrenceSchema.safeParse({ freq: 'daily', interval: 1 }).success).toBe(true);
    expect(recurrenceSchema.safeParse({ freq: 'monthly', interval: 0 }).success).toBe(false);
    expect(recurrenceSchema.safeParse({ freq: 'yearly', interval: 100 }).success).toBe(false);
  });

  it('reminder_title_bounds', () => {
    expect(reminderSchema.safeParse(reminder).success).toBe(true);
    expect(reminderSchema.safeParse({ ...reminder, title: '' }).success).toBe(false);
    expect(reminderSchema.safeParse({ ...reminder, title: 'x'.repeat(201) }).success).toBe(false);
    const create = methods['reminders.create'].params;
    expect(create.safeParse({ title: 'Appeler', at: 1 }).success).toBe(true);
    expect(create.safeParse({ title: '', at: 1 }).success).toBe(false);
    expect(create.safeParse({ title: 'x'.repeat(201), at: 1 }).success).toBe(false);
    expect(reminderSchema.safeParse({ ...reminder, localTime: '2026-10-21 15:00' }).success).toBe(false);
  });

  it('reminders_act_minutes_bounds', () => {
    const p = methods['reminders.act'].params;
    expect(p.safeParse({ id: 'r1', action: 'snooze', minutes: 10 }).success).toBe(true);
    expect(p.safeParse({ id: 'r1', action: 'snooze', minutes: 10080 }).success).toBe(true);
    expect(p.safeParse({ id: 'r1', action: 'snooze', minutes: 0 }).success).toBe(false);
    expect(p.safeParse({ id: 'r1', action: 'snooze', minutes: 10081 }).success).toBe(false);
    expect(p.safeParse({ id: 'r1', action: 'snooze', minutes: 1.5 }).success).toBe(false);
    expect(p.safeParse({ id: 'r1', action: 'explode' }).success).toBe(false);
    // Snooze needs minutes, reschedule needs a time.
    expect(p.safeParse({ id: 'r1', action: 'snooze' }).success).toBe(false);
    expect(p.safeParse({ id: 'r1', action: 'reschedule' }).success).toBe(false);
    expect(p.safeParse({ id: 'r1', action: 'reschedule', at: 1 }).success).toBe(true);
    expect(p.safeParse({ id: 'r1', action: 'done' }).success).toBe(true);
  });

  it('calendar_events_range_max_8_days', () => {
    const p = coreMethods['calendar.events'].params;
    expect(p.safeParse({ from: 0, to: 8 * DAY, limit: 50 }).success).toBe(true);
    expect(p.safeParse({ from: 0, to: 8 * DAY + 1, limit: 50 }).success).toBe(false);
    expect(p.safeParse({ from: DAY, to: 0, limit: 50 }).success).toBe(false);
    expect(p.safeParse({ from: 0, to: DAY, limit: 201 }).success).toBe(false);
    expect(p.safeParse({ from: -DAY, to: 0, limit: 50 }).success).toBe(false);
    const event = { id: 'e', title: 't', start: DAY, end: DAY, allDay: false, location: null, calendar: 'c' };
    const r = coreMethods['calendar.events'].result;
    expect(r.safeParse({ events: [event] }).success).toBe(true);
    expect(r.safeParse({ events: [{ ...event, end: DAY - 1 }] }).success).toBe(false);
    expect(coreMethods['calendar.status'].result.safeParse({ status: 'not_determined' }).success).toBe(true);
  });

  it('calendar_title_limit_counts_code_points', () => {
    // The core cuts titles at 200 chars (Rust code points): 150 emoji + 50 letters is 350 UTF-16 units.
    const title = '📅'.repeat(150) + 'a'.repeat(50);
    expect(Array.from(title)).toHaveLength(200);
    const event = { id: 'e', title, start: DAY, end: DAY, allDay: false, location: null, calendar: 'c' };
    expect(coreMethods['calendar.events'].result.safeParse({ events: [event] }).success).toBe(true);
    expect(coreMethods['calendar.events'].result.safeParse({ events: [{ ...event, title: title + 'b' }] }).success).toBe(false);
  });

  it('recap_entry_limits_count_code_points', () => {
    // `composeRecap` cuts title (200) and detail (600) by code points: emoji count once.
    const entry = { id: 'e1', sourceId: 'gmail', category: 'client', title: '📩'.repeat(150) + 'a'.repeat(50), from: null, at: DAY, detail: '📩'.repeat(600) };
    expect(recapEntrySchema.safeParse(entry).success).toBe(true);
    expect(recapEntrySchema.safeParse({ ...entry, title: entry.title + 'b' }).success).toBe(false);
    expect(recapEntrySchema.safeParse({ ...entry, detail: entry.detail + 'b' }).success).toBe(false);
  });

  it('calendar_event_before_1970_clamped', () => {
    const event = { id: 'e', title: 't', start: -5, end: DAY, allDay: false, location: null, calendar: 'c' };
    const r = coreMethods['calendar.events'].result.parse({ events: [event] });
    expect(r.events[0]).toMatchObject({ start: 0, end: DAY });
  });

  it('voice_reply_accepts_listen_after_still_strict', () => {
    const p = brainNotifications['voice.reply'].params;
    expect(p.safeParse({ text: 'Bonjour', listenAfter: true }).success).toBe(true);
    expect(p.safeParse({ text: 'Bonjour' }).success).toBe(true);
    expect(p.safeParse({ text: 'Bonjour', listenAfter: 'yes' }).success).toBe(false);
    expect(p.safeParse({ text: 'Bonjour', volume: 3 }).success).toBe(false);
  });

  it('voice_utterance_unverified_optional_still_strict', () => {
    const p = methods['voice.utterance'].params;
    expect(p.safeParse({ text: 'oui', lang: 'fr', at: 1, unverified: true }).success).toBe(true);
    expect(p.safeParse({ text: 'oui', lang: 'fr', at: 1 }).success).toBe(true);
    expect(p.safeParse({ text: 'oui', lang: 'fr', at: 1, unverified: 'yes' }).success).toBe(false);
    expect(p.safeParse({ text: 'oui', lang: 'fr', at: 1, verified: false }).success).toBe(false);
  });

  it('activity_spans_max_500', () => {
    const p = notifications['activity.spans'].params;
    const span = { bundleId: 'com.example.app', name: 'Example', start: 0, end: 1000 };
    expect(p.safeParse({ spans: Array(500).fill(span) }).success).toBe(true);
    expect(p.safeParse({ spans: Array(501).fill(span) }).success).toBe(false);
    expect(p.safeParse({ spans: [{ ...span, bundleId: 'x'.repeat(256) }] }).success).toBe(false);
    expect(p.safeParse({ spans: [{ ...span, start: 2000 }] }).success).toBe(false);
    expect(notifications['system.power'].params.safeParse({ state: 'wake', at: 1 }).success).toBe(true);
    expect(notifications['system.power'].params.safeParse({ state: 'reboot', at: 1 }).success).toBe(false);
    expect(notifications['system.timezone'].params.safeParse({ tz: 'Europe/Paris', at: 1 }).success).toBe(true);
    expect(notifications['system.timezone'].params.safeParse({ tz: 'Etc/GMT+1', at: 1 }).success).toBe(true);
    expect(notifications['system.timezone'].params.safeParse({ tz: '../etc', at: 1 }).success).toBe(false);
    expect(notifications['system.timezone'].params.safeParse({ tz: '', at: 1 }).success).toBe(false);
  });

  it('tool_event_summary_optional', () => {
    const base = { kind: 'tool', callId: 'c', tool: 'reminders_create', status: 'ok', undoable: true };
    expect(agentEventSchema.safeParse(base).success).toBe(true);
    expect(agentEventSchema.safeParse({ ...base, summary: 'Rappel créé' }).success).toBe(true);
    expect(agentEventSchema.safeParse({ ...base, summary: 'x'.repeat(201) }).success).toBe(false);
  });

  it('daily_event_and_panel_snapshot_shapes', () => {
    expect(dailyEventSchema.safeParse({ kind: 'panel_changed' }).success).toBe(true);
    expect(dailyEventSchema.safeParse({ kind: 'alert_closed', id: 'a', reason: 'snoozed' }).success).toBe(true);
    expect(dailyEventSchema.safeParse({ kind: 'dnd', dnd: { until: null, auto: 'camera' } }).success).toBe(true);
    expect(dailyEventSchema.safeParse({ kind: 'recap_ready' }).success).toBe(false);
    const snapshot = {
      reminders: [reminder],
      tasks: [],
      jobs: [],
      actions: [],
      dnd: { until: null, auto: null },
      lastRecapId: null,
    };
    expect(panelSnapshotSchema.safeParse(snapshot).success).toBe(true);
    const action = { at: 1, tool: 't', summary: 's', status: 'ok' };
    expect(panelSnapshotSchema.safeParse({ ...snapshot, actions: Array(21).fill(action) }).success).toBe(false);
  });

  it('panel_snapshot_worst_case_under_900_kb', () => {
    // Control characters serialize as six bytes each (\u0001), the worst case for JSON size.
    const c = (n: number) => '\u0001'.repeat(n);
    const big = 9_007_199_254_740_991;
    const fullReminder = {
      ...reminder,
      id: c(64),
      title: c(200),
      dueAt: big,
      recurrence: { freq: 'weekly', interval: 99, byWeekday: ['mo', 'tu', 'we', 'th', 'fr', 'sa', 'su'], until: big },
      taskId: c(64),
    };
    const task = { id: c(64), title: c(200), notes: c(2000), dueAt: big, status: 'open', createdAt: big, doneAt: big };
    const job = { id: c(64), kind: 'screen_task', label: c(120), startedAt: big, state: 'running' };
    const action = { at: big, tool: c(64), summary: c(200), status: 'refused' };
    const snapshot = {
      reminders: Array(50).fill(fullReminder),
      tasks: Array(50).fill(task),
      jobs: Array(50).fill(job),
      actions: Array(20).fill(action),
      dnd: { until: big, auto: 'fullscreen' },
      lastRecapId: c(64),
    };
    expect(panelSnapshotSchema.safeParse(snapshot).success).toBe(true);
    expect(panelSnapshotSchema.safeParse({ ...snapshot, tasks: Array(51).fill(task) }).success).toBe(false);
    const bytes = Buffer.byteLength(JSON.stringify({ jsonrpc: '2.0', id: 1, result: snapshot }));
    expect(bytes).toBeLessThan(900 * 1024);
  });
});
