import { z } from 'zod';
import { hardwareInfoSchema } from './hardware.js';
import { agentEventSchema } from './agentEvents.js';
import {
  localDownloadParamsSchema,
  localDownloadProgressSchema,
  localLibraryEntrySchema,
  tierIdSchema,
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

const noParams = z.object({}).strict().optional();
const okBool = z.object({ ok: z.boolean() });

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
  'agent.ask': {
    params: z.object({
      text: z.string().min(1).max(4000),
      trigger: z.enum(['text', 'voice', 'shortcut']),
      conversationId: z.string().optional(),
    }),
    result: z.object({ turnId: z.string() }),
  },
  'agent.confirm': {
    // `approval` : jeton émis par le cœur au clic, pour une action protégée.
    params: z.object({ requestId: z.string(), approved: z.boolean(), approval: z.string().min(1).max(128).optional() }),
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
  'recap.feedback': {
    params: z.object({ recapId: dailyId, entryId: dailyId, mute: z.enum(['sender', 'category', 'source']) }),
    result: okBool,
  },
  'notify.dnd': {
    params: z.object({ until: epochMs.nullable() }),
    result: z.object({ ok: z.literal(true) }),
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
  /** Avancement d'un téléchargement de modèle local (relayé à l'interface). */
  'models.local.progress': {
    params: localDownloadProgressSchema,
  },
  /** Reminder alerts, panel changes, do-not-disturb and recap readiness. */
  'daily.event': {
    params: dailyEventSchema,
  },
} as const;

export type BrainNotificationName = keyof typeof brainNotifications;

export type MethodName = keyof typeof methods;
