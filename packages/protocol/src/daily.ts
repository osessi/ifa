import { z } from 'zod';
import { eventConditionSchema, exactlyOneAutomationTrigger } from './triggers.js';

/** Where a source's content may go: any model, the local model only, or never read. */
export const sourcePolicySchema = z.enum(['online', 'local', 'refuse']);
export type SourcePolicy = z.infer<typeof sourcePolicySchema>;

// Every array and string is bounded so a message stays well under the 1 MB frame limit.
export const dailyIdSchema = z.string().min(1).max(64);
/** Unix time in milliseconds. */
export const epochMsSchema = z.number().int().nonnegative();
export const dailyTitleSchema = z.string().min(1).max(200);
const id = dailyIdSchema;
const ms = epochMsSchema;
const title = dailyTitleSchema;

export const weekdaySchema = z.enum(['mo', 'tu', 'we', 'th', 'fr', 'sa', 'su']);
export type Weekday = z.infer<typeof weekdaySchema>;

export const recurrenceSchema = z
  .object({
    freq: z.enum(['daily', 'weekly', 'monthly', 'yearly']),
    interval: z.number().int().min(1).max(99),
    byWeekday: z.array(weekdaySchema).min(1).max(7).optional(),
    until: ms.optional(),
  })
  .refine((r) => (r.freq === 'weekly') === (r.byWeekday !== undefined), {
    message: 'byWeekday is required for weekly recurrences and allowed for them only',
    path: ['byWeekday'],
  });
export type Recurrence = z.infer<typeof recurrenceSchema>;

export const reminderChannelSchema = z.enum(['bubble', 'voice', 'both']);
export type ReminderChannel = z.infer<typeof reminderChannelSchema>;
/** `missed`: a past occurrence of a recurring reminder that was never done; shown as late until acted on. */
export const reminderStateSchema = z.enum(['scheduled', 'prealerted', 'ringing', 'done', 'cancelled', 'missed']);
export type ReminderState = z.infer<typeof reminderStateSchema>;
export const prealertMinSchema = z.number().int().min(0).max(1440);

export const reminderSchema = z.object({
  id,
  title,
  dueAt: ms,
  /** Wall-clock time the user asked for, in the zone it was set: 'YYYY-MM-DDTHH:mm'. */
  localTime: z.string().regex(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/),
  recurrence: recurrenceSchema.nullable(),
  prealertMin: prealertMinSchema,
  channel: reminderChannelSchema,
  state: reminderStateSchema,
  late: z.boolean(),
  repeats: z.number().int().nonnegative(),
  createdBy: z.enum(['user', 'agent']),
  taskId: id.nullable(),
});
export type Reminder = z.infer<typeof reminderSchema>;

export const taskStatusSchema = z.enum(['open', 'done']);
export const taskNotesSchema = z.string().max(2000);
export const dailyTaskSchema = z.object({
  id,
  title,
  notes: taskNotesSchema.nullable(),
  dueAt: ms.nullable(),
  status: taskStatusSchema,
  createdAt: ms,
  doneAt: ms.nullable(),
});
export type DailyTask = z.infer<typeof dailyTaskSchema>;

export const alertSchema = z.object({
  id,
  type: z.enum(['prealert', 'reminder', 'followup', 'notice', 'recap', 'greeting', 'automation']),
  title: z.string().max(200),
  body: z.string().max(500).nullable(),
  at: ms,
  late: z.boolean(),
  reminderId: id.nullable(),
  recapId: id.nullable(),
  automationId: id.nullable().optional(),
  actions: z.array(z.enum(['done', 'snooze', 'reschedule', 'open_panel', 'mute', 'dismiss', 'run_now'])).max(6),
});
export type Alert = z.infer<typeof alertSchema>;

export const jobSchema = z.object({
  id,
  kind: z.enum(['agent_turn', 'recap', 'screen_task', 'automation', 'other']),
  label: z.string().max(120),
  startedAt: ms,
  state: z.enum(['running', 'waiting']),
});
export type Job = z.infer<typeof jobSchema>;

export const actionEntrySchema = z.object({
  at: ms,
  tool: z.string().max(64),
  summary: z.string().max(200),
  status: z.enum(['ok', 'error', 'denied', 'refused']),
});
export type ActionEntry = z.infer<typeof actionEntrySchema>;

export const quietSignalsSchema = z.object({
  cameraInUse: z.boolean(),
  fullscreen: z.boolean(),
  recordingApp: z.string().max(120).nullable(),
  /** `null`: unknown (no prompt-free way to tell on this system). */
  micInUseByOther: z.boolean().nullable(),
});
export type QuietSignals = z.infer<typeof quietSignalsSchema>;

export const dndStateSchema = z.object({
  until: ms.nullable(),
  auto: z.enum(['camera', 'fullscreen', 'recording', 'mic']).nullable(),
});
export type DndState = z.infer<typeof dndStateSchema>;

export const panelSnapshotSchema = z.object({
  /** Ringing first, then the next 20 by `dueAt`. */
  reminders: z.array(reminderSchema).max(50),
  /** Open tasks, by `dueAt` then `createdAt`. */
  tasks: z.array(dailyTaskSchema).max(50),
  jobs: z.array(jobSchema).max(50),
  /** Latest 20. */
  actions: z.array(actionEntrySchema).max(20),
  dnd: dndStateSchema,
  lastRecapId: id.nullable(),
});
export type PanelSnapshot = z.infer<typeof panelSnapshotSchema>;

// --- Automations: instructions the owner schedules, run by Ifa unattended -------------------

/** Times of an automation are at least this far apart (also across midnight, checked by the brain). */
export const AUTOMATION_MIN_GAP_MIN = 15;
const HHMM_RE = /^([01]\d|2[0-3]):[0-5]\d$/;
const minuteOfDay = (t: string) => Number(t.slice(0, 2)) * 60 + Number(t.slice(3));

export const automationScheduleSchema = z
  .object({
    /** Local 'HH:mm', sorted, distinct, consecutive ones at least 15 min apart. */
    times: z.array(z.string().regex(HHMM_RE)).min(1).max(24),
    /** 'YYYY-MM-DD': the day of a one-off, or the first day of a repeat (null: the day it was created). */
    date: z
      .string()
      .regex(/^\d{4}-\d{2}-\d{2}$/)
      .nullable(),
    /** null: one-off on `date`. */
    repeat: recurrenceSchema.nullable(),
  })
  .refine((s) => s.times.every((t, i) => i === 0 || minuteOfDay(t) - minuteOfDay(s.times[i - 1]!) >= AUTOMATION_MIN_GAP_MIN), {
    message: 'times must be sorted and at least 15 min apart',
    path: ['times'],
  })
  .refine((s) => s.repeat !== null || s.date !== null, { message: 'a one-off needs its date', path: ['date'] });
export type AutomationSchedule = z.infer<typeof automationScheduleSchema>;

export const automationRunStatusSchema = z.enum(['done', 'waiting_owner', 'failed', 'missed', 'interrupted']);
export type AutomationRunStatus = z.infer<typeof automationRunStatusSchema>;

export const automationSchema = z
  .object({
    id,
    title: z.string().min(1).max(80),
    /** The owner's own words, verbatim (shown only). */
    instruction: z.string().min(1).max(500),
    /** null for an event automation (`on`). */
    schedule: automationScheduleSchema.nullable(),
    /** The event it waits for instead of a time (step 9); null for a scheduled one. */
    on: eventConditionSchema.nullable(),
    state: z.enum(['active', 'paused']),
    nextRunAt: ms.nullable(),
    /** `sent`: for an automation that sends, whether its standing send went out on that run. */
    lastRun: z.object({ at: ms, status: automationRunStatusSchema, sent: z.boolean().optional() }).nullable(),
    /** Display only; the send grant itself lives in the core. */
    /** `revoked`: its grant is gone (deleted then restored): every send waits for the owner. */
    sends: z.object({ app: z.string().max(80), recipient: z.string().max(80), revoked: z.literal(true).optional() }).nullable(),
  })
  .refine(exactlyOneAutomationTrigger, { message: 'exactly one of schedule and on', path: ['on'] });
export type Automation = z.infer<typeof automationSchema>;
export const AUTOMATIONS_MAX = 50;

export const importanceCategorySchema = z.enum([
  'client',
  'quote',
  'invoice',
  'proposal',
  'awaiting_reply',
  'urgent',
  'reminder',
  'task',
  'event',
  'weather',
  'other',
  // Classified by the recap triage; never important.
  'prospecting',
  'newsletter',
  'chit_chat',
]);
export type ImportanceCategory = z.infer<typeof importanceCategorySchema>;

/**
 * Categories a recap mute without a sender may never cover: what the recap exists to tell, Ifa's own items and the
 * unclassified (a message crafted to be classified so must not invite the owner to silence the whole category).
 */
export const UNMUTABLE_CATEGORIES: ReadonlySet<string> = new Set<ImportanceCategory>([
  'client',
  'quote',
  'invoice',
  'proposal',
  'awaiting_reply',
  'urgent',
  'event',
  'reminder',
  'task',
  'other',
]);

export const recapEntrySchema = z.object({
  id,
  sourceId: id,
  category: importanceCategorySchema,
  title: z.string().max(200),
  from: z.string().max(80).nullable(),
  at: ms,
  detail: z.string().max(600).nullable(),
});
export type RecapEntry = z.infer<typeof recapEntrySchema>;

export const recapSchema = z.object({
  id,
  createdAt: ms,
  since: ms,
  until: ms,
  entries: z.array(recapEntrySchema).max(100),
  spoken: z.string().max(2000),
  sources: z
    .array(
      z.object({
        id,
        status: z.enum(['ok', 'unavailable', 'refused', 'disabled', 'error']),
        reason: z.string().max(80).nullable(),
        count: z.number().int().nonnegative(),
      }),
    )
    .max(32),
});
export type Recap = z.infer<typeof recapSchema>;

/** Notification `daily.event` (brain → core → interface). */
export const dailyEventSchema = z.discriminatedUnion('kind', [
  z.object({ kind: z.literal('alert'), alert: alertSchema }),
  z.object({
    kind: z.literal('alert_closed'),
    id,
    reason: z.enum(['done', 'snoozed', 'cancelled', 'dismissed', 'superseded']),
  }),
  z.object({ kind: z.literal('panel_changed') }),
  z.object({ kind: z.literal('dnd'), dnd: dndStateSchema }),
  z.object({ kind: z.literal('recap_ready'), recapId: id }),
]);
export type DailyEvent = z.infer<typeof dailyEventSchema>;

/** EventKit returns ongoing events that began before 1970: such a time reads as 0 (the core clamps too). */
const clampedMs = z
  .number()
  .int()
  .transform((v) => Math.max(0, v))
  .pipe(ms);

export const calendarEventSchema = z
  .object({
    id: z.string().min(1).max(255),
    title: z.string().max(200),
    start: clampedMs,
    end: clampedMs,
    allDay: z.boolean(),
    location: z.string().max(200).nullable(),
    calendar: z.string().max(80),
  })
  .refine((e) => e.end >= e.start, { message: 'end before start', path: ['end'] });
export type CalendarEvent = z.infer<typeof calendarEventSchema>;

export const CALENDAR_MAX_RANGE_MS = 8 * 86_400_000;
