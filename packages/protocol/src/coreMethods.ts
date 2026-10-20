import { z } from 'zod';
import { hardwareInfoSchema } from './hardware.js';

const noParams = z.object({}).strict().optional();
const ok = z.object({ ok: z.literal(true) });
const path = z.string().min(1);

/** Méthodes que le cerveau appelle sur le cœur (cerveau → cœur). */
export const coreMethods = {
  'secrets.get': {
    params: z.object({ name: z.string().min(1) }),
    result: z.object({ value: z.string().nullable() }),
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
    // `approval` : jeton à usage unique rendu par `auth.biometric { action }` pour exactement
    // cette action ; le cœur refuse la corbeille sans jeton valide (`-32024`).
    params: z.object({ path, approval: z.string().min(1).max(128).optional() }),
    result: z.object({ trashedPath: z.string() }),
  },
  'system.move': {
    params: z.object({ from: path, to: path }),
    result: ok,
  },
  'auth.biometric': {
    // Soit `action` : action structurée (outil du cœur + paramètres) ; le cœur rédige lui-même
    // le texte de l'invite et, si l'utilisateur accepte, rend un jeton lié à cette action exacte.
    // Soit `reason` (texte libre) : simple oui/non, sans jeton, n'autorise rien côté cœur.
    params: z
      .object({
        reason: z.string().min(1).max(200).optional(),
        action: z
          .object({ tool: z.string().min(1).max(64), params: z.record(z.string(), z.unknown()) })
          .optional(),
      })
      .refine((p) => (p.reason === undefined) !== (p.action === undefined), {
        message: 'reason ou action, exactement un des deux',
      }),
    result: z.object({ ok: z.boolean(), token: z.string().min(1).optional() }),
  },
  'hardware.probe': {
    params: noParams,
    result: hardwareInfoSchema,
  },
} as const;

export type CoreMethodName = keyof typeof coreMethods;
