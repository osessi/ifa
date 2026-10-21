import { z } from 'zod';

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
  type: z.enum(['prealert', 'reminder', 'followup', 'notice', 'recap', 'greeting']),
  title: z.string().max(200),
  body: z.string().max(500).nullable(),
  at: ms,
  late: z.boolean(),
  reminderId: id.nullable(),
  recapId: id.nullable(),
  actions: z.array(z.enum(['done', 'snooze', 'reschedule', 'open_panel', 'mute', 'dismiss'])).max(6),
});
export type Alert = z.infer<typeof alertSchema>;

export const jobSchema = z.object({
  id,
  kind: z.enum(['agent_turn', 'recap', 'screen_task', 'other']),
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

export const activitySpanSchema = z
  .object({
    bundleId: z.string().min(1).max(255),
    name: z.string().max(120),
    start: ms,
    end: ms,
  })
  .refine((s) => s.end >= s.start, { message: 'end before start', path: ['end'] });
export type ActivitySpan = z.infer<typeof activitySpanSchema>;
