import { z } from 'zod';
import { hardwareInfoSchema } from './hardware.js';
import { agentEventSchema, riskSchema } from './agentEvents.js';
import { grantAutomationIdSchema, sensitiveAppSchema } from './coreMethods.js';
import { triggersConfigCoreSchema } from './triggers.js';
import { discoveredToolSchema, discoverySchema, installApprovalSchema, moduleDraftSchema, moduleViewSchema } from './modules.js';
import {
  localDownloadParamsSchema,
  localDownloadProgressSchema,
  localLibraryEntrySchema,
  tierIdSchema,
  sttLibrarySchema,
  sttUseSchema,
  voicePackDownloadResultSchema,
  voicePackStatusSchema,
} from './models.js';
import {
  AUTOMATIONS_MAX,
  automationSchema,
  dailyEventSchema,
  dailyIdSchema as dailyId,
  dailyTitleSchema as dailyTitle,
  epochMsSchema as epochMs,
  dailyTaskSchema,
  panelSnapshotSchema,
  prealertMinSchema,
  recapSchema,
  recurrenceSchema,
  reminderChannelSchema,
  reminderSchema,
  taskNotesSchema,
  taskStatusSchema,
} from './daily.js';
import {
  activitySessionSchema,
  episodeRecordSchema,
  entityRecordSchema,
  factRecordSchema,
  forgetReportSchema,
  forgetTargetSchema,
  graphEdgeSchema,
  graphNodeIdSchema,
  graphNodeSchema,
  memoryChangedSchema,
  memoryPressureSchema,
  memoryGraphParamsSchema,
  memoryHitSchema,
  memoryItemKindSchema,
  memoryListParamsSchema,
  memoryRecordSchema,
  memorySearchParamsSchema,
  memoryStatsSchema,
  memoryUpdateParamsSchema,
  mergeCandidateSchema,
} from './memory.js';
import { SPEAKER_NAME_MAX, meetingIdSchema, meetingNoteSchema, meetingReadySchema, meetingSummarySchema, speakerIdSchema } from './meetings.js';
import { DICTATION_TEXT_MAX, dictationPolishParamsSchema } from './dictation.js';

const noParams = z.object({}).strict().optional();
const okBool = z.object({ ok: z.boolean() });

/**
 * One audit log row as the journal shows it: the stored columns without payload or hashes, plus
 * the short codes read from the payload (`outcome` falls back to a result `status`, or `denied` /
 * `allowed` from a Legba decision). Never arguments or content.
 */
export const auditRowSchema = z.object({
  id: z.number().int(),
  ts: z.number().int(),
  actor: z.string(),
  action: z.string(),
  tool: z.string().nullable(),
  trigger: z.string().nullable(),
  outcome: z.string().nullable(),
  risk: z.string().nullable(),
});
export type AuditRow = z.infer<typeof auditRowSchema>;

/**
 * Longest `voice.utterance` text the brain accepts. The core already caps every transcript
 * (after the wake word, push-to-talk and follow-up alike) at 400 characters
 * (`MAX_COMMAND_CHARS` in `crates/ifa-voice/src/wake.rs`); this bound only rejects malformed input.
 */
export const MAX_UTTERANCE_CHARS = 4000;
/** Longest text the brain may ask the core to speak. */
export const MAX_REPLY_CHARS = 8000;

export const methods = {
  'system.ping': {
    params: noParams,
    result: z.object({ pong: z.literal(true), version: z.string() }),
  },
  'brain.init': {
    params: z.object({
      dbPath: z.string().min(1),
      dbKeyHex: z.string().regex(/^[0-9a-fA-F]{64}$/, 'expected 64 hex characters'),
      modelsDir: z.string().min(1).optional(),
      hardware: hardwareInfoSchema.optional(),
    }),
    result: z.object({ ok: z.literal(true) }),
  },
  'settings.get': {
    params: z.object({ key: z.string() }),
    result: z.object({ value: z.unknown().nullable() }),
  },
  'settings.set': {
    params: z.object({ key: z.string(), value: z.unknown() }),
    result: z.object({ ok: z.literal(true) }),
  },
  'audit.verify': {
    params: noParams,
    result: z.object({ ok: z.boolean(), brokenAt: z.number().int().nullable() }),
  },
  'audit.list': {
    // Newest first; `before` is a row id (the previous page's `next`).
    params: z.object({ before: z.number().int().positive().optional(), limit: z.number().int().min(1).max(200).optional() }),
    result: z.object({ rows: z.array(auditRowSchema), next: z.number().int().nullable() }),
  },
  'agent.ask': {
    params: z.object({
      text: z.string().min(1).max(4000),
      trigger: z.enum(['text', 'voice', 'shortcut']),
      conversationId: z.string().optional(),
    }),
    result: z.object({ turnId: z.string() }),
  },
  // « Demander à Ifa » (memory graph, the owner's click): the brain reads the element's label itself and asks a fixed
  // question about it, the label as untrusted data (trigger `graph`).
  'agent.ask_about': {
    params: z.object({ nodeId: graphNodeIdSchema }).strict(),
    result: z.object({ turnId: z.string() }),
  },
  'agent.confirm': {
    // `approval` : jeton émis par le cœur au clic, pour une action protégée.
    // `via`: how the owner answered (default `click`); `voice`: the core heard a verified « oui » / « non ».
    params: z.object({
      requestId: z.string(),
      approved: z.boolean(),
      approval: z.string().min(1).max(128).optional(),
      via: z.enum(['click', 'voice']).optional(),
    }),
    result: z.object({ ok: z.boolean() }),
  },
  'agent.cancel': {
    params: z.object({ turnId: z.string() }),
    result: z.object({ ok: z.literal(true) }),
  },
  'agent.undo': {
    params: z.object({ callId: z.string() }),
    result: z.object({ ok: z.boolean() }),
  },
  // Formes précisées par les tâches 7 (catalogue, rôles) et 8 (état des modèles) : ici, contrat souple.
  'models.status': {
    params: noParams,
    result: z.object({}).passthrough(),
  },
  'models.catalog': {
    params: noParams,
    result: z.object({
      entries: z.array(z.object({ id: z.string() }).passthrough()),
      presets: z.record(z.string(), z.unknown()),
    }),
  },
  // OpenRouter's public model list (tool-capable models only), cached a day by the brain.
  'models.openrouter_catalog': {
    params: noParams,
    result: z.object({
      models: z.array(
        z.object({
          id: z.string(),
          label: z.string(),
          vision: z.boolean(),
          priceInPerM: z.number().nullable(),
          priceOutPerM: z.number().nullable(),
        }),
      ),
    }),
  },
  // Bibliothèque des modèles locaux (Task 8) : rien n'est téléchargé sans cette demande de
  // l'utilisateur ; progression par la notification `models.local.progress`.
  'models.local.library': {
    params: noParams,
    result: z.object({
      tier: tierIdSchema,
      detectedTier: tierIdSchema,
      models: z.array(localLibraryEntrySchema),
      /** Espace libre du dossier des modèles, en octets (`null` : inconnu). */
      freeBytes: z.number().nullable(),
    }),
  },
  'models.local.download': {
    params: localDownloadParamsSchema,
    // Rend la main tout de suite : le téléchargement continue en arrière-plan.
    result: z.object({ id: z.string() }),
  },
  'models.local.cancel': {
    // Le fichier partiel est gardé : un nouveau téléchargement reprend là où il s'est arrêté.
    params: z.object({ id: z.string().min(1).max(200) }),
    result: z.object({ ok: z.boolean() }),
  },
  'models.local.delete': {
    params: z.object({ id: z.string().min(1).max(200) }),
    result: z.object({ ok: z.boolean() }),
  },
  // Voice pack (VAD, wake features, voiceprint, whisper): pinned files, downloaded only on
  // request; progress on `models.local.progress` with id `voice_pack`.
  'models.voice_pack.status': {
    params: noParams,
    result: voicePackStatusSchema,
  },
  'models.voice_pack.download': {
    params: noParams,
    result: voicePackDownloadResultSchema,
  },
  'models.voice_pack.cancel': {
    params: noParams,
    result: z.object({ ok: z.boolean() }),
  },
  // Transcription library (dictation, meetings): pinned models downloaded on the owner's click;
  // progress on `models.local.progress` with id `stt:<id>`; refusals: STT_ERROR_CODE, message = code.
  'models.stt.list': {
    params: noParams,
    result: sttLibrarySchema,
  },
  'models.stt.download': {
    // `acceptPersonal`: the owner acknowledged a personal-use licence (required for those models).
    params: z.object({ id: z.string().min(1).max(100), acceptPersonal: z.boolean().optional() }).strict(),
    result: z.object({ started: z.literal(true) }),
  },
  'models.stt.cancel': {
    params: z.object({ id: z.string().min(1).max(100) }).strict(),
    result: z.object({ ok: z.boolean() }),
  },
  'models.stt.delete': {
    params: z.object({ id: z.string().min(1).max(100) }).strict(),
    result: z.object({ ok: z.boolean() }),
  },
  'models.stt.choose': {
    params: z.object({ use: sttUseSchema, id: z.string().min(1).max(100) }).strict(),
    result: z.object({ ok: z.literal(true) }),
  },
  'usage.summary': {
    params: z.object({ days: z.number().int().min(1).max(90) }),
    result: z.object({
      rows: z.array(
        z.object({
          day: z.string(),
          provider: z.string(),
          model: z.string(),
          inputTokens: z.number(),
          outputTokens: z.number(),
          costUsd: z.number().nullable(),
        }),
      ),
    }),
  },
  /**
   * Notification core -> brain: a command spoken by the owner (wake word removed).
   * `at` is the Unix time in milliseconds. The brain answers with the `voice.reply` notification.
   */
  'voice.utterance': {
    params: z
      .object({
        text: z.string().max(MAX_UTTERANCE_CHARS),
        lang: z.string().min(1).max(16),
        at: z.number().int().nonnegative(),
        /**
         * A short closed-set answer (« oui », « c'est fait », « plus tard »…) given after Ifa's
         * own question, too short for the voiceprint to check. The brain may use it only for the
         * pending reminder's own actions, never as a command.
         */
        unverified: z.boolean().optional(),
      })
      .strict(),
    result: z.null(),
  },
  'reminders.list': {
    params: z.object({ status: z.enum(['active', 'done', 'all']), limit: z.number().int().min(1).max(200) }),
    result: z.object({ items: z.array(reminderSchema).max(200) }),
  },
  'reminders.create': {
    params: z.object({
      title: dailyTitle,
      at: epochMs,
      prealertMin: prealertMinSchema.optional(),
      channel: reminderChannelSchema.optional(),
      recurrence: recurrenceSchema.optional(),
    }),
    result: z.object({ id: dailyId }),
  },
  'reminders.act': {
    params: z
      .object({
        id: dailyId,
        action: z.enum(['done', 'snooze', 'cancel', 'reschedule']),
        minutes: z.number().int().min(1).max(10080).optional(),
        at: epochMs.optional(),
      })
      .refine((p) => p.action !== 'snooze' || p.minutes !== undefined, {
        message: 'snooze requires minutes',
        path: ['minutes'],
      })
      .refine((p) => p.action !== 'reschedule' || p.at !== undefined, {
        message: 'reschedule requires at',
        path: ['at'],
      }),
    result: okBool,
  },
  'tasks.list': {
    params: z.object({ status: z.enum(['open', 'done', 'all']) }),
    // shortcut: no paging, at most 100 items; add a cursor if the panel ever needs more.
    result: z.object({ items: z.array(dailyTaskSchema).max(100) }),
  },
  'tasks.add': {
    params: z.object({ title: dailyTitle, dueAt: epochMs.optional(), notes: taskNotesSchema.optional() }),
    result: z.object({ id: dailyId }),
  },
  'tasks.update': {
    params: z.object({
      id: dailyId,
      title: dailyTitle.optional(),
      dueAt: epochMs.nullable().optional(),
      notes: taskNotesSchema.nullable().optional(),
      status: taskStatusSchema.optional(),
    }),
    result: okBool,
  },
  'tasks.remove': {
    params: z.object({ id: dailyId }),
    result: okBool,
  },
  'panel.snapshot': {
    params: noParams,
    result: panelSnapshotSchema,
  },
  'recap.get': {
    params: z.object({ id: dailyId.optional() }).optional(),
    result: z.object({ recap: recapSchema.nullable() }),
  },
  'recap.run': {
    params: noParams,
    result: z.object({ id: dailyId }),
  },
  /** The notice card's « mute » button (alerts window): that sender of that source is not told about again. */
  'notice.mute': {
    params: z.object({ noticeId: z.string().regex(/^[A-Za-z0-9_-]{1,48}$/) }),
    result: okBool,
  },
  'recap.feedback': {
    params: z.object({ recapId: dailyId, entryId: dailyId, mute: z.enum(['sender', 'category', 'source']) }),
    result: okBool,
  },
  'notify.dnd': {
    params: z.object({ until: epochMs.nullable() }),
    result: z.object({ ok: z.literal(true) }),
  },
  /**
   * An incoming call banner (core -> brain): its app and caller as read, untrusted, never sent to
   * a model nor logged. The brain answers with the owner's call settings (`calls.announce`,
   * `calls.answer`, both on by default) and the phrase to speak (`null`: do-not-disturb, card only).
   */
  'calls.ringing': {
    params: z.object({ app: z.string().max(80).nullable(), caller: z.string().max(80).nullable() }).strict(),
    result: z.object({ announce: z.boolean(), answer: z.boolean(), text: z.string().max(200).nullable() }),
  },
  /**
   * Dictation clean-up (core -> brain): the words after the owner's text rules, rewritten by one
   * tool-less call under the `dictation` source's policy (local by default). The text is data: never
   * stored, never logged. Late, refused or implausible: `fallback`, and `text` is the input as is.
   */
  'dictation.polish': {
    params: dictationPolishParamsSchema,
    result: z.object({ text: z.string().max(DICTATION_TEXT_MAX * 4), fallback: z.boolean() }),
  },
  /**
   * A processed meeting (core -> brain): stored in the encrypted database, then summarised, its
   * owner's tasks added and the meeting kept in memory, as the `meetings` source's policy allows.
   * The core deletes the audio once this answers.
   */
  'meeting.ready': {
    params: meetingReadySchema,
    result: z.object({ id: meetingIdSchema }),
  },
  /** Meeting notes for the meetings window (B5), newest first. */
  'meetings.list': {
    params: z.object({ limit: z.number().int().min(1).max(200).optional() }).strict().optional(),
    result: z.object({ items: z.array(meetingSummarySchema) }),
  },
  'meetings.get': {
    params: z.object({ id: meetingIdSchema }).strict(),
    result: z.object({ meeting: meetingNoteSchema.nullable() }),
  },
  /** « Intervenant 1 » is « Paul »: the note and the memory say so from now on. */
  'meetings.rename_speaker': {
    params: z.object({ id: meetingIdSchema, speaker: speakerIdSchema, name: z.string().min(1).max(SPEAKER_NAME_MAX) }).strict(),
    result: okBool,
  },
  /** The owner's click on a proposed action item (its index) or « Tout ajouter »: panel tasks, once each. */
  'meetings.add_tasks': {
    params: z
      .object({ id: meetingIdSchema, index: z.union([z.number().int().min(0).max(100), z.literal('all')]) })
      .strict(),
    result: z.object({ added: z.number().int().nonnegative() }),
  },
  /** Deletes the note and forgets the meeting from memory (its tasks stay in the panel). */
  'meetings.delete': {
    params: z.object({ id: meetingIdSchema }).strict(),
    result: okBool,
  },
  'meetings.markdown': {
    params: z.object({ id: meetingIdSchema }).strict(),
    result: z.object({ markdown: z.string().nullable() }),
  },
  /** Automations for the panel (not in `panel.snapshot`, which keeps its size budget). */
  'automations.list': {
    params: noParams,
    result: z.object({ items: z.array(automationSchema).max(AUTOMATIONS_MAX) }),
  },
  /** The owner's panel or card button; `run_now` starts an owner turn with the automation's words. */
  'automations.act': {
    params: z.object({ id: dailyId, action: z.enum(['pause', 'resume', 'delete', 'run_now']) }),
    result: okBool,
  },
  // Memory (step 7). Lists are paginated: one message stays under 1 MB.
  'memory.search': {
    params: memorySearchParamsSchema,
    result: z.object({
      hits: z.array(memoryHitSchema),
      range: z.object({ from: z.number().int(), to: z.number().int() }).nullable(),
      mode: z.enum(['hybrid', 'fts_only']),
    }),
  },
  'memory.list': {
    params: memoryListParamsSchema,
    result: z.object({ items: z.array(memoryRecordSchema), next: z.string().nullable() }),
  },
  'memory.get': {
    params: z.object({ kind: memoryItemKindSchema, id: z.string().min(1).max(200) }).strict(),
    result: z.object({
      record: memoryRecordSchema,
      facts: z.array(factRecordSchema),
      episodes: z.array(episodeRecordSchema),
      entities: z.array(entityRecordSchema),
    }),
  },
  'memory.update': {
    params: memoryUpdateParamsSchema,
    result: z.object({ ok: z.literal(true) }),
  },
  /** Immediate hard delete (the unlocked memory window); the agent tool goes through undo. */
  'memory.forget': {
    params: z.object({ targets: z.array(forgetTargetSchema).min(1).max(500) }).strict(),
    result: forgetReportSchema,
  },
  'memory.pin': {
    params: z
      .object({ kind: memoryItemKindSchema, id: z.string().min(1).max(200), pinned: z.boolean() })
      .strict(),
    result: z.object({ ok: z.boolean() }),
  },
  'memory.merges': {
    params: noParams,
    result: z.object({ candidates: z.array(mergeCandidateSchema) }),
  },
  'memory.merge': {
    params: z
      .object({
        candidateId: z.number().int(),
        decision: z.enum(['merge', 'reject']),
        keep: z.enum(['a', 'b']).optional(),
      })
      .strict(),
    result: z.object({ ok: z.boolean() }),
  },
  'memory.export': {
    params: z
      .object({
        path: z.string().min(1).max(4096),
        includeActivity: z.boolean(),
        /** How the core authorised it (fresh biometric), recorded in the audit log. */
        authorization: z.literal('biometric').optional(),
      })
      .strict(),
    result: z.object({
      counts: z.object({
        episodes: z.number().int().nonnegative(),
        facts: z.number().int().nonnegative(),
        entities: z.number().int().nonnegative(),
        summaries: z.number().int().nonnegative(),
        activity: z.number().int().nonnegative(),
      }),
    }),
  },
  /** Screen time per range (the memory window's days, local midnights computed by the window); activity is local-only. */
  'memory.screen_time': {
    params: z
      .object({
        ranges: z
          .array(
            z
              .object({ from: z.number().int().nonnegative(), to: z.number().int().nonnegative() })
              .strict()
              .refine((r) => r.from < r.to, { message: 'expected from < to' }),
          )
          .min(1)
          .max(62),
      })
      .strict(),
    result: z.object({
      days: z.array(
        z.object({
          from: z.number().int(),
          to: z.number().int(),
          totalMinutes: z.number().nonnegative(),
          apps: z.array(z.object({ app: z.string(), bundleId: z.string(), minutes: z.number().nonnegative() })),
        }),
      ),
    }),
  },
  'memory.graph': {
    params: memoryGraphParamsSchema,
    result: z.object({
      nodes: z.array(graphNodeSchema),
      edges: z.array(graphEdgeSchema),
      next: z.string().nullable(),
      /** An `ids` lookup whose edges hit the byte budget. */
      truncated: z.boolean().optional(),
    }),
  },
  'memory.stats': {
    params: noParams,
    result: memoryStatsSchema,
  },
  /** Trigger bindings as the core needs them (taps, hotkeys); an instruction's text never leaves the brain. */
  'triggers.config': {
    params: noParams,
    result: triggersConfigCoreSchema,
  },
  /** A tap pattern or a hotkey bound by the owner fired; the brain runs its action. */
  'triggers.fire': {
    params: z.object({ source: z.enum(['tap', 'hotkey']), ruleId: z.string().min(1).max(32) }).strict(),
    result: z.object({ ok: z.boolean(), reason: z.enum(['unknown_rule', 'rate_limited', 'disabled']).optional() }),
  },
  // Modules (« Bô »): only what the owner adds in the settings window.
  'modules.list': {
    params: noParams,
    result: z.object({ items: z.array(moduleViewSchema) }),
  },
  'modules.discover': {
    params: z.object({ draft: moduleDraftSchema }).strict(),
    result: discoverySchema,
  },
  'modules.install': {
    params: z.object({ draft: moduleDraftSchema, approval: installApprovalSchema }).strict(),
    result: z.object({ ok: z.literal(true), id: z.string() }),
  },
  'modules.update': {
    params: z
      .object({
        id: z.string().min(1).max(64),
        enabled: z.boolean().optional(),
        toolRisks: z.record(z.string().min(1).max(64), riskSchema).optional(),
        approvePins: z.boolean().optional(),
        /** What the owner approved on the pin review (`modules.review_pins`), bound to its digest. */
        approvedPins: z.object({ digest: z.string().regex(/^[0-9a-f]{64}$/), tools: installApprovalSchema.shape.tools }).strict().optional(),
        /** A new sign-in: the module is tried again and restored. */
        reconnected: z.boolean().optional(),
      })
      .strict(),
    result: z.object({ ok: z.boolean() }),
  },
  /** The changed and new tools of an installed module, for the owner to review before approving them. */
  'modules.review_pins': {
    params: z.object({ id: z.string().min(1).max(64) }).strict(),
    result: z.object({ tools: z.array(discoveredToolSchema).max(64), digest: z.string() }),
  },
  'modules.remove': {
    params: z.object({ id: z.string().min(1).max(64) }).strict(),
    result: z.object({ ok: z.boolean() }),
  },
  'modules.log': {
    params: z.object({ id: z.string().min(1).max(64) }).strict(),
    result: z.object({ lines: z.array(z.string()).max(50) }),
  },
  /** Zone capture: the owner's sensitive apps (not `online`), for the core's privacy rules before it captures. */
  'screen.sensitive_apps': {
    params: z.object({}).strict(),
    result: z.object({ apps: z.array(sensitiveAppSchema).max(16) }),
  },
  /**
   * « Demander à Ifa » about the owner's zone capture (maybe annotated): one vision call without
   * tools, never an action. The core captured it through its privacy rules (masks painted);
   * `app`, `source` and `localOnly` are its own tags; the image is untrusted screen content.
   */
  'screen.ask_image': {
    params: z
      .object({
        question: z.string().trim().min(1).max(500),
        image: z.object({ mime: z.literal('image/jpeg'), base64: z.string().min(1).max(820_000) }).strict(),
        app: z.object({ bundleId: z.string().max(255).nullable(), name: z.string().max(200) }).strict(),
        source: z.string().max(32).nullable(),
        localOnly: z.boolean(),
      })
      .strict(),
    result: z.union([z.object({ answer: z.string() }), z.object({ error: z.string(), message: z.string() })]),
  },
} as const;

/** Notifications du cœur vers le cerveau (sans réponse). */
export const notifications = {
  'secrets.changed': {
    params: z.object({ name: z.string().min(1) }),
  },
  /** Power and session events, so the brain reconciles reminders and greets. */
  'system.power': {
    params: z.object({ state: z.enum(['launch', 'sleep', 'wake', 'lock', 'unlock']), at: epochMs }),
  },
  /** The system time zone changed (IANA name): the brain adopts it and reconciles reminders. */
  'system.timezone': {
    params: z.object({ tz: z.string().regex(/^[A-Za-z0-9_+\-]+(\/[A-Za-z0-9_+\-]+)*$/).max(64), at: epochMs }),
  },
  /** Closed app/window sessions from the core's activity tracker (local-only data). */
  'activity.sessions': {
    params: z.object({ sessions: z.array(activitySessionSchema).min(1).max(100) }).strict(),
  },
  /** The screen session was interrupted (the owner moved the mouse, or pressed Stop). */
  'screen.interrupted': {
    params: z.object({ sessionId: z.string().min(1), reason: z.enum(['user_mouse', 'user_stop']) }),
  },
  /**
   * An app came to the front (only the bundle ids `events.watch` asked for). `ownAction`: Ifa itself opened it.
   * `at` in Unix milliseconds.
   */
  'system.app_activated': {
    params: z.object({ bundleId: z.string().min(1).max(255), at: z.number().int().nonnegative(), ownAction: z.boolean() }).strict(),
  },
  /** A file appeared in a watched folder the owner picked (`ownAction`: Ifa wrote it). */
  'system.file_added': {
    params: z
      .object({
        folder: z.string().min(1).max(1024),
        name: z.string().min(1).max(255),
        at: z.number().int().nonnegative(),
        ownAction: z.boolean(),
      })
      .strict(),
  },
  /** A watched folder can no longer be read (access revoked in System Settings): it is no longer watched. */
  'system.folder_denied': {
    params: z.object({ folder: z.string().min(1).max(1024), reason: z.literal('access_denied') }).strict(),
  },
  /** What this Mac can tell about taps: left/right (two microphones) and an accelerometer. */
  'triggers.hardware': {
    params: z.object({ sideAvailable: z.boolean(), accelerometer: z.boolean() }).strict(),
  },
  /**
   * The owner dropped files on the orb or the band: regular files only, canonical paths, already
   * checked by the core (at most 20, each at most 200 MB, no folder, no symlink). The drop is the
   * owner's grant to read them; their content is untrusted.
   */
  'files.dropped': {
    params: z
      .object({
        paths: z.array(z.string().min(1).max(4096)).min(1).max(20),
        via: z.enum(['orb', 'band']),
      })
      .strict(),
  },
  /** The core answered or declined an incoming call (owner's verified voice or band click), for the audit; no names. */
  'calls.answered': {
    params: z
      .object({ action: z.enum(['answer', 'decline']), via: z.enum(['voice', 'click']), ok: z.boolean() })
      .strict(),
  },
  /** The owner removed an automation's standing send grant in the settings (ids only). */
  'grants.revoked': {
    params: z.object({ automationId: grantAutomationIdSchema }).strict(),
  },
  /**
   * A notification banner of a watched source (`banners.watch`), already filtered by the core:
   * denied apps, one-time codes and over 20 a minute dropped, text cleaned. Untrusted text:
   * shown, never spoken verbatim, never in the audit.
   */
  'notice.banner': {
    params: z
      .object({
        source: z.string().regex(/^[a-z_]{1,32}$/),
        at: z.number().int().nonnegative(),
        title: z.string().max(200).nullable(),
        subtitle: z.string().max(200).nullable(),
        body: z.string().max(500).nullable(),
      })
      .strict(),
  },
} as const;

export type NotificationName = keyof typeof notifications;

/**
 * Notifications du cerveau vers le cœur (sans réponse). Leurs paramètres sont vérifiés avant
 * l'envoi : une notification non conforme n'est pas émise.
 */
export const brainNotifications = {
  /** Texte que le cœur lit à voix haute. */
  'voice.reply': {
    // `listenAfter`: open the microphone for a short follow-up once speech ends.
    params: z.object({ text: z.string().max(MAX_REPLY_CHARS), listenAfter: z.boolean().optional() }).strict(),
  },
  /** Événement d'un tour de l'agent, toujours avec l'identifiant du tour. */
  'agent.event': {
    params: z.intersection(agentEventSchema, z.object({ turnId: z.string() })),
  },
  /** An automation's turn starts or ends: the core lets it run screen sessions; nothing of it reaches any window. */
  'agent.background': {
    params: z.object({ turnId: z.string().min(1).max(128), active: z.boolean() }).strict(),
  },
  /** Avancement d'un téléchargement de modèle local (relayé à l'interface). */
  'models.local.progress': {
    params: localDownloadProgressSchema,
  },
  /** Every voice pack file is downloaded and verified: the core restarts the voice. */
  'voice.models_ready': {
    params: z.object({}).strict(),
  },
  /** Reminder alerts, panel changes, do-not-disturb and recap readiness. */
  'daily.event': {
    params: dailyEventSchema,
  },
  /** What Ifa did with a dropped file, for the orb's chip (« Mémorisé », « Rangé dans Factures »); plain text. */
  'orb.chip': {
    params: z.object({ text: z.string().min(1).max(80) }).strict(),
  },
  /** A calendar event with a video link starts: the core may propose to record it (never starts). */
  'meeting.propose': {
    params: z.object({}).strict(),
  },
  /** Memory items changed (step 8 refreshes the graph). */
  'memory.changed': {
    params: memoryChangedSchema,
  },
  /** Storage is short: the owner is asked to free space (numbers only, text from i18n). */
  'memory.pressure': {
    params: memoryPressureSchema,
  },
} as const;

export type BrainNotificationName = keyof typeof brainNotifications;

export type MethodName = keyof typeof methods;
