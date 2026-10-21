import { z } from 'zod';
import { hardwareInfoSchema } from './hardware.js';
import { agentEventSchema, riskSchema } from './agentEvents.js';
import { triggersConfigCoreSchema } from './triggers.js';
import { discoverySchema, installApprovalSchema, moduleDraftSchema, moduleViewSchema } from './modules.js';
import {
  localDownloadParamsSchema,
  localDownloadProgressSchema,
  localLibraryEntrySchema,
  tierIdSchema,
} from './models.js';
import {
  activitySessionSchema,
  episodeRecordSchema,
  entityRecordSchema,
  factRecordSchema,
  forgetReportSchema,
  forgetTargetSchema,
  graphEdgeSchema,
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

const noParams = z.object({}).strict().optional();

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
      })
      .strict(),
    result: z.null(),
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
      })
      .strict(),
    result: z.object({ ok: z.boolean() }),
  },
  'modules.remove': {
    params: z.object({ id: z.string().min(1).max(64) }).strict(),
    result: z.object({ ok: z.boolean() }),
  },
  'modules.log': {
    params: z.object({ id: z.string().min(1).max(64) }).strict(),
    result: z.object({ lines: z.array(z.string()).max(50) }),
  },
} as const;

/** Notifications du cœur vers le cerveau (sans réponse). */
export const notifications = {
  'secrets.changed': {
    params: z.object({ name: z.string().min(1) }),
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
  /** What this Mac can tell about taps: left/right (two microphones) and an accelerometer. */
  'triggers.hardware': {
    params: z.object({ sideAvailable: z.boolean(), accelerometer: z.boolean() }).strict(),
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
    params: z.object({ text: z.string().max(MAX_REPLY_CHARS) }).strict(),
  },
  /** Événement d'un tour de l'agent, toujours avec l'identifiant du tour. */
  'agent.event': {
    params: z.intersection(agentEventSchema, z.object({ turnId: z.string() })),
  },
  /** Avancement d'un téléchargement de modèle local (relayé à l'interface). */
  'models.local.progress': {
    params: localDownloadProgressSchema,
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
