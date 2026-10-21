import { z } from 'zod';
import { hardwareInfoSchema } from './hardware.js';
import { CALENDAR_MAX_RANGE_MS, calendarEventSchema, epochMsSchema, quietSignalsSchema } from './daily.js';

const noParams = z.object({}).strict().optional();
const ok = z.object({ ok: z.literal(true) });
const path = z.string().min(1);
/** Jeton d'approbation émis par le cœur (clic sur la bulle ou biométrie), à usage unique. */
const approval = z.string().min(1).max(128);
/** Action protégée décrite de façon structurée : outil du cœur et paramètres exacts. */
export const approvalActionSchema = z.object({
  tool: z.string().min(1).max(64),
  params: z.record(z.string(), z.unknown()),
});

/** Méthodes que le cerveau appelle sur le cœur (cerveau → cœur). */
export const coreMethods = {
  'secrets.get': {
    params: z.object({ name: z.string().min(1) }),
    // `origin` : origine à laquelle le cœur lie la clé (DashScope, fournisseurs personnalisés) ;
    // le cerveau refuse de l'envoyer ailleurs.
    result: z.object({ value: z.string().nullable(), origin: z.string().optional() }),
  },
  'system.open': {
    params: z.object({
      target: z.discriminatedUnion('kind', [
        z.object({ kind: z.literal('path'), path }),
        z.object({ kind: z.literal('reveal'), path }),
        z.object({ kind: z.literal('app'), name: z.string().min(1) }),
      ]),
    }),
    // `revealed` : l'élément a seulement été montré dans le Finder (application par défaut hors
    // de la liste sûre), pas ouvert.
    result: z.object({ ok: z.literal(true), revealed: z.boolean().optional() }),
  },
  'system.search': {
    params: z.object({
      query: z.string().min(1).max(200),
      kind: z.enum(['any', 'folder', 'document', 'image', 'audio', 'video', 'app']),
      limit: z.number().int().min(1).max(50),
    }),
    result: z.object({
      items: z.array(
        z.object({
          path: z.string(),
          name: z.string(),
          kind: z.string(),
          parent: z.string(),
          modifiedAt: z.number(),
        }),
      ),
    }),
  },
  'system.volume': {
    params: z.object({
      action: z.enum(['get', 'set', 'up', 'down', 'mute', 'unmute']),
      level: z.number().int().min(0).max(100).optional(),
    }),
    result: z.object({ level: z.number(), muted: z.boolean() }),
  },
  'system.media': {
    params: z.object({
      player: z.enum(['music', 'spotify']),
      action: z.enum(['play', 'pause', 'toggle', 'next', 'previous', 'playQuery']),
      query: z.string().min(1).max(200).optional(),
    }),
    result: ok,
  },
  'system.trash': {
    // `approval` : jeton du cœur pour exactement cette action (clic ou biométrie) ; sans lui, le
    // cœur refuse (`-32024`). `undoToken` : jeton du déplacement inverse, pour l'annulation.
    params: z.object({ path, approval: approval.optional() }),
    result: z.object({ trashedPath: z.string(), undoToken: approval.optional() }),
  },
  'system.move': {
    // Déplacement approuvé : `movedPath` (emplacement final) et `undoToken` (jeton du déplacement
    // inverse, pour l'annulation). Rien de tel pour l'annulation elle-même.
    params: z.object({ from: path, to: path, approval: approval.optional() }),
    result: z.object({ ok: z.literal(true), movedPath: z.string().optional(), undoToken: approval.optional() }),
  },
  'auth.biometric': {
    // Action structurée : le cœur rédige lui-même le texte de l'invite et, si l'utilisateur
    // accepte, rend un jeton lié à cette action exacte. Jamais de texte libre.
    params: z.object({ action: approvalActionSchema }).strict(),
    result: z.object({ ok: z.boolean(), token: approval.optional() }),
  },
  'apps.resolve': {
    // Application installée (dossiers d'applications seulement) : identifiant de bundle exact,
    // nom du bundle ou nom affiché.
    params: z.object({ name: z.string().min(1).max(64) }),
    result: z.object({ bundleId: z.string(), path: z.string() }),
  },
  'hardware.probe': {
    params: noParams,
    result: hardwareInfoSchema,
  },
  /** Prompt-free quiet-moment signals, probed only when something is about to be announced. */
  'system.quiet': {
    params: noParams,
    result: quietSignalsSchema,
  },
  /** Status read only: never triggers the permission prompt. */
  'calendar.status': {
    params: noParams,
    result: z.object({ status: z.enum(['granted', 'denied', 'not_determined', 'restricted', 'unsupported']) }),
  },
  'calendar.events': {
    params: z
      .object({ from: epochMsSchema, to: epochMsSchema, limit: z.number().int().min(1).max(200) })
      .refine((p) => p.to >= p.from && p.to - p.from <= CALENDAR_MAX_RANGE_MS, {
        message: 'range must be ordered and at most 8 days',
        path: ['to'],
      }),
    result: z.object({ events: z.array(calendarEventSchema).max(200) }),
  },
} as const;

export type CoreMethodName = keyof typeof coreMethods;
