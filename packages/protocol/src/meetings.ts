import { z } from 'zod';

/** Meeting notes (step 12): the core's transcript by speaker, and the notes the brain keeps. */

/** Ids made by the core (`meeting::new_id`): hex time, a dash, hex randomness. */
export const meetingIdSchema = z.string().regex(/^[0-9a-f-]{1,64}$/);
/** « me » (the owner), « ifa », « p1 »… (the others, in order of appearance). */
export const speakerIdSchema = z.string().regex(/^(me|ifa|p[0-9]{1,3})$/);
/** Characters (code points, as the core's Rust `chars()` counts them) of one line at most. */
export const MEETING_LINE_CHARS = 2000;
export const MEETING_LINES_MAX = 5000;
/** Most transcript characters stored per meeting (90 min of talk is far below). */
export const MEETING_TEXT_MAX = 200_000;
export const SPEAKER_NAME_MAX = 80;

const seconds = z.number().min(0).max(86_400);

export const meetingLineSchema = z
  .object({
    speaker: speakerIdSchema,
    start: seconds,
    end: seconds,
    // UTF-16 units first (at most two per code point), so a huge string is refused before it is walked.
    text: z
      .string()
      .max(MEETING_LINE_CHARS * 2)
      .refine((t) => Array.from(t).length <= MEETING_LINE_CHARS, { message: `at most ${MEETING_LINE_CHARS} characters` }),
  })
  .strict();
export type MeetingLine = z.infer<typeof meetingLineSchema>;

export const systemAudioStateSchema = z.enum(['capturing', 'refused', 'unsupported', 'silent']);
/** Whether the others' voices were told apart (`corrupt`: the diarizer model failed its checks). */
export const meetingVoicesSchema = z.enum(['ok', 'missing', 'corrupt']);

/** `meeting.ready` (core -> brain): one processed meeting. Every line is untrusted text. */
export const meetingReadySchema = z
  .object({
    id: meetingIdSchema,
    title: z.string().max(200).nullable(),
    /** The meeting app's bundle id or executable, when one was in front. */
    app: z.string().max(255).nullable(),
    startedAt: z.number().int().nonnegative(),
    seconds,
    systemState: systemAudioStateSchema,
    speakers: z.array(speakerIdSchema).max(1000),
    lines: z.array(meetingLineSchema).max(MEETING_LINES_MAX),
    gaps: z.array(z.tuple([seconds, seconds])).max(1000),
    voices: meetingVoicesSchema,
  })
  .strict();
export type MeetingReady = z.infer<typeof meetingReadySchema>;

export const meetingTaskSchema = z.object({
  title: z.string().max(200),
  /** As the model named them; « Vous » is the owner. */
  owner: z.string().max(SPEAKER_NAME_MAX).nullable(),
  /** `YYYY-MM-DD`. */
  due: z.string().max(10).nullable(),
  /** The task created in the panel (the owner's own), else null. */
  taskId: z.string().nullable(),
});
export type MeetingTask = z.infer<typeof meetingTaskSchema>;

export const meetingSummarySchema = z.object({
  id: meetingIdSchema,
  title: z.string().nullable(),
  startedAt: z.number().int(),
  seconds: z.number(),
  tasks: z.number().int().nonnegative(),
});

export const meetingNoteSchema = z.object({
  id: meetingIdSchema,
  title: z.string().nullable(),
  app: z.string().nullable(),
  startedAt: z.number().int(),
  seconds: z.number(),
  systemState: systemAudioStateSchema,
  voices: meetingVoicesSchema,
  /** Each speaker and the name the owner gave it. */
  speakers: z.array(z.object({ id: speakerIdSchema, name: z.string().nullable() })),
  lines: z.array(meetingLineSchema),
  gaps: z.array(z.tuple([z.number(), z.number()])),
  /** Null: no model could write it (none, refused source, failed call). */
  summary: z.string().nullable(),
  decisions: z.array(z.string()),
  tasks: z.array(meetingTaskSchema),
  localOnly: z.boolean(),
});
export type MeetingNote = z.infer<typeof meetingNoteSchema>;
