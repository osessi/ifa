import { describe, expect, it } from 'vitest';
import {
  agentEventSchema,
  brainNotifications,
  coreMethods,
  dailyEventSchema,
  methods,
  notifications,
  panelSnapshotSchema,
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
  });

  it('calendar_events_range_max_8_days', () => {
    const p = coreMethods['calendar.events'].params;
    expect(p.safeParse({ from: 0, to: 8 * DAY, limit: 50 }).success).toBe(true);
    expect(p.safeParse({ from: 0, to: 8 * DAY + 1, limit: 50 }).success).toBe(false);
    expect(p.safeParse({ from: DAY, to: 0, limit: 50 }).success).toBe(false);
    expect(p.safeParse({ from: 0, to: DAY, limit: 201 }).success).toBe(false);
    expect(coreMethods['calendar.status'].result.safeParse({ status: 'not_determined' }).success).toBe(true);
  });

  it('voice_reply_accepts_listen_after_still_strict', () => {
    const p = brainNotifications['voice.reply'].params;
    expect(p.safeParse({ text: 'Bonjour', listenAfter: true }).success).toBe(true);
    expect(p.safeParse({ text: 'Bonjour' }).success).toBe(true);
    expect(p.safeParse({ text: 'Bonjour', listenAfter: 'yes' }).success).toBe(false);
    expect(p.safeParse({ text: 'Bonjour', volume: 3 }).success).toBe(false);
  });

  it('activity_spans_max_500', () => {
    const p = notifications['activity.spans'].params;
    const span = { bundleId: 'com.example.app', name: 'Example', start: 0, end: 1000 };
    expect(p.safeParse({ spans: Array(500).fill(span) }).success).toBe(true);
    expect(p.safeParse({ spans: Array(501).fill(span) }).success).toBe(false);
    expect(p.safeParse({ spans: [{ ...span, bundleId: 'x'.repeat(256) }] }).success).toBe(false);
    expect(notifications['system.power'].params.safeParse({ state: 'wake', at: 1 }).success).toBe(true);
    expect(notifications['system.power'].params.safeParse({ state: 'reboot', at: 1 }).success).toBe(false);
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
});
