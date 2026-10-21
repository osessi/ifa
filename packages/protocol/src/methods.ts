import { z } from 'zod';
import { hardwareInfoSchema } from './hardware.js';
import { agentEventSchema } from './agentEvents.js';
import { grantAutomationIdSchema } from './coreMethods.js';
import {
  localDownloadParamsSchema,
  localDownloadProgressSchema,
  localLibraryEntrySchema,
  tierIdSchema,
} from './models.js';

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
} as const;

/** Notifications du cœur vers le cerveau (sans réponse). */
export const notifications = {
  'secrets.changed': {
    params: z.object({ name: z.string().min(1) }),
  },
  /** The screen session was interrupted (the owner moved the mouse, or pressed Stop). */
  'screen.interrupted': {
    params: z.object({ sessionId: z.string().min(1), reason: z.enum(['user_mouse', 'user_stop']) }),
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
} as const;

export type BrainNotificationName = keyof typeof brainNotifications;

export type MethodName = keyof typeof methods;
