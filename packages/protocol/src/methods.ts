import { z } from 'zod';
import { hardwareInfoSchema } from './hardware.js';
import { localDownloadParamsSchema, localLibraryEntrySchema, tierIdSchema } from './models.js';

const noParams = z.object({}).strict().optional();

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
} as const;

/** Notifications du cœur vers le cerveau (sans réponse). */
export const notifications = {
  'secrets.changed': {
    params: z.object({ name: z.string().min(1) }),
  },
} as const;

export type NotificationName = keyof typeof notifications;

export type MethodName = keyof typeof methods;
