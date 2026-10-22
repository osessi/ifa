import { z } from 'zod';
import { triggerSchema } from './triggers.js';

export const roleSchema = z.enum(['local_simple', 'general', 'complex', 'vision']);
export type Role = z.infer<typeof roleSchema>;

export const riskSchema = z.enum(['read', 'local_write', 'external', 'irreversible']);
export type Risk = z.infer<typeof riskSchema>;

export const routeReasonSchema = z.enum([
  'local_only',
  'no_cloud',
  'cap',
  'no_local',
  'classified',
  'classifier_failed',
  'fallback',
  'vision',
]);
export type RouteReason = z.infer<typeof routeReasonSchema>;

/** Événement de l'agent (notification `agent.event`), toujours accompagné de `turnId`. */
export const agentEventSchema = z.discriminatedUnion('kind', [
  z.object({
    kind: z.literal('state'),
    state: z.enum(['routing', 'thinking', 'acting', 'confirming', 'done']),
    /** What started the turn; sent with the first `routing` state. */
    trigger: triggerSchema.optional(),
  }),
  z.object({
    kind: z.literal('route'),
    role: roleSchema,
    provider: z.string(),
    model: z.string(),
    online: z.boolean(),
    reason: routeReasonSchema,
  }),
  z.object({ kind: z.literal('text'), delta: z.string() }),
  z.object({
    kind: z.literal('confirm'),
    requestId: z.string(),
    tool: z.string(),
    summary: z.string(),
    risk: riskSchema,
    untrusted: z.boolean(),
    expiresAt: z.number(),
    // Action protégée (corbeille, déplacement) : le cœur en rédige le texte affiché et, au clic,
    // émet lui-même le jeton d'approbation. Retirée avant l'interface.
    action: z.object({ tool: z.string(), params: z.record(z.string(), z.unknown()) }).optional(),
    /** Approved by a click only, never by voice: the core may raise it, never lower it. Removed before the interface. */
    clickOnly: z.literal(true).optional(),
    /** Core-written only: the owner's verified « Ifa, oui » / « Ifa, non » may answer this card. */
    voice: z.boolean().optional(),
    /** Send card (core-written only, brain values dropped): where the send happens. */
    place: z.object({ app: z.string(), title: z.string().nullable() }).optional(),
    /**
     * `message`: the live value of the field that will be sent (`null`: not verifiable). Then
     * texts Ifa typed there (`typed`) and the one this action types (`pending`); `complete`
     * false when shown elided or cleaned (`chars`: full length); `omitted`: older texts not kept;
     * `unlogged`: other input (keys, paste, drop) reached the field and is not shown.
     */
    typed: z
      .object({
        message: z
          .object({ text: z.string(), chars: z.number().int().nonnegative(), complete: z.boolean() })
          .nullable()
          .optional(),
        items: z.array(
          z.object({
            kind: z.enum(['typed', 'pending']),
            text: z.string(),
            chars: z.number().int().nonnegative(),
            complete: z.boolean(),
          }),
        ),
        omitted: z.number().int().nonnegative(),
        unlogged: z.boolean().optional(),
      })
      .optional(),
    /**
     * Who receives the send, read live from the same compose or chat region (core-written
     * only): mail To/Cc/Bcc chips and typed addresses, or the chat's name; `null`: not
     * verifiable (the card is click-only). `subject`: the mail's subject, when there is one.
     */
    recipients: z
      .array(z.object({ field: z.enum(['to', 'cc', 'bcc', 'chat']), text: z.string() }))
      .nullable()
      .optional(),
    subject: z.string().nullable().optional(),
  }),
  /** Code asked to the owner in the bubble (core → bubble only; the answer goes to the core). */
  z.object({
    kind: z.literal('fill_request'),
    requestId: z.string(),
    prompt: z.string(),
    /** Written by the core: the frontmost app and the field's site (`null`: not a web page). */
    app: z.string(),
    host: z.string().nullable(),
    /** The field shows what is typed (the bubble then accepts only a short code). */
    visible: z.boolean(),
  }),
  /** The code request is over (answered, refused, timed out, or the session stopped). */
  z.object({ kind: z.literal('fill_closed'), requestId: z.string() }),
  /**
   * Standing send grant card (core → bubble only): the core's text, one button « Autoriser avec
   * Touch ID » (click only, never a spoken answer); the click goes to the core.
   */
  z.object({ kind: z.literal('grant_request'), requestId: z.string(), text: z.string() }),
  z.object({ kind: z.literal('grant_closed'), requestId: z.string() }),
  /**
   * Preview of a screen action's confirmation: JPEG crop of the masked snapshot around the
   * target. Sent by the core to the bubble only, after the card; never by or to the brain.
   */
  z.object({
    kind: z.literal('confirm_preview'),
    requestId: z.string(),
    preview: z.object({ mime: z.literal('image/jpeg'), base64: z.string() }),
  }),
  /** The core posts synthetic input (core → bubble only): approvals are refused meanwhile. */
  z.object({ kind: z.literal('screen_input'), active: z.boolean() }),
  z.object({
    kind: z.literal('confirm_closed'),
    requestId: z.string(),
    outcome: z.enum(['approved', 'refused', 'timeout']),
  }),
  z.object({
    kind: z.literal('warning'),
    code: z.enum(['suspicious_content', 'cap_reached', 'fallback_local', 'trigger_rate_limited']),
    detail: z.string(),
  }),
  z.object({
    kind: z.literal('tool'),
    callId: z.string(),
    tool: z.string(),
    status: z.enum(['running', 'ok', 'error', 'denied', 'refused']),
    undoable: z.boolean(),
    /** Short French label for the panel's action feed. */
    summary: z.string().max(200).optional(),
  }),
  /** Progress of a screen session (bubble « Ifa contrôle l'écran »). */
  z.object({
    kind: z.literal('screen'),
    state: z.enum(['started', 'step', 'paused', 'ended']),
    step: z.number().int().nonnegative().optional(),
    summary: z.string().max(400).optional(),
  }),
  z.object({
    kind: z.literal('done'),
    text: z.string(),
    conversationId: z.string(),
    show: z.boolean(),
    speak: z.boolean(),
  }),
  z.object({
    kind: z.literal('error'),
    code: z.enum([
      'no_model',
      'no_vision_model',
      'bad_key',
      'cancelled',
      'step_limit',
      'internal',
      'interrupted',
      'no_screen_permission',
      'screen_unchanged',
      'screen_refused',
    ]),
    message: z.string(),
  }),
]);

export type AgentEvent = z.infer<typeof agentEventSchema>;
/** Ce qui circule réellement : l'événement plus l'identifiant du tour. */
export type AgentEventMessage = AgentEvent & { turnId: string };
