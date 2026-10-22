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

/**
 * JSON-RPC error codes of the `screen.*` methods. `PermissionMissing` carries
 * `data.permission` (`screenRecording` | `accessibility`), `Privacy` carries `data.reason`.
 */
export const ScreenErrorCode = {
  /** No valid core-minted approval token for this exact action (shared with `system.*`). */
  ApprovalRequired: -32024,
  PermissionMissing: -32030,
  Privacy: -32031,
  StaleSnapshot: -32032,
  SecureField: -32033,
  IfaWindow: -32034,
  Interrupted: -32035,
  OutOfBounds: -32036,
} as const;

/** Longest text a `type` action may carry (`MAX_TYPED_CHARS` in `crates/ifa-screen`). */
export const MAX_SCREEN_TYPED_CHARS = 2000;
/** Longest `wait` action, in milliseconds (`MAX_WAIT_MS`). */
export const MAX_SCREEN_WAIT_MS = 3000;
/** Largest scroll per axis, in lines (`MAX_SCROLL_LINES`). */
export const MAX_SCREEN_SCROLL_LINES = 50;

const finite = z.number().finite();
/** Action target: an element of the snapshot, or a point in pixels of the image sent to the model. */
export const screenTargetSchema = z.discriminatedUnion('kind', [
  z.object({ kind: z.literal('element'), id: z.number().int().nonnegative() }).strict(),
  z.object({ kind: z.literal('point'), x: finite, y: finite }).strict(),
]);
const scrollLines = z.number().int().min(-MAX_SCREEN_SCROLL_LINES).max(MAX_SCREEN_SCROLL_LINES);
/** One action on the screen (mirror of `ScreenAction` in `crates/ifa-screen`). */
export const screenActionSchema = z.discriminatedUnion('kind', [
  z
    .object({
      kind: z.literal('click'),
      target: screenTargetSchema,
      button: z.enum(['left', 'right']),
      count: z.number().int().min(1).max(2),
    })
    .strict(),
  z
    .object({
      kind: z.literal('type'),
      text: z.string().min(1).max(MAX_SCREEN_TYPED_CHARS),
      target: screenTargetSchema.nullable().optional(),
    })
    .strict(),
  z.object({ kind: z.literal('key'), keys: z.string().min(1).max(64) }).strict(),
  z
    .object({
      kind: z.literal('scroll'),
      target: screenTargetSchema.nullable().optional(),
      dx: scrollLines,
      dy: scrollLines,
    })
    .strict(),
  z.object({ kind: z.literal('drag'), from: screenTargetSchema, to: screenTargetSchema }).strict(),
  z.object({ kind: z.literal('wait'), ms: z.number().int().min(0).max(MAX_SCREEN_WAIT_MS) }).strict(),
]);
export type ScreenAction = z.infer<typeof screenActionSchema>;

export const screenRiskSchema = z.enum(['navigate', 'input', 'consequential', 'financial']);
export type ScreenRisk = z.infer<typeof screenRiskSchema>;

const permissionState = z.enum(['granted', 'denied', 'unsupported']);
const rect = z.object({ x: z.number(), y: z.number(), w: z.number(), h: z.number() });
/** Node of the accessibility tree sent to the model. */
export const axNodeSchema = z.object({
  id: z.number().int().nonnegative(),
  role: z.string(),
  label: z.string(),
  value: z.string().nullable(),
  secure: z.boolean(),
  frame: rect,
  enabled: z.boolean(),
  focused: z.boolean(),
  pressable: z.boolean(),
  depth: z.number().int().nonnegative(),
  inWebArea: z.boolean().optional(),
  ancestorLabels: z.array(z.string()).optional(),
  ancestorsTruncated: z.boolean().optional(),
  altLabels: z.array(z.string()).optional(),
  /** Text field of a window where a secret or code was typed: value withheld, image blacked out. */
  masked: z.boolean().optional(),
});
export type AxNode = z.infer<typeof axNodeSchema>;
const sessionId = z.string().min(1).max(128);
const snapshotId = z.string().min(1).max(160);

/** Méthodes que le cerveau appelle sur le cœur (cerveau → cœur). */
export const coreMethods = {
  'secrets.get': {
    params: z.object({ name: z.string().min(1) }),
    // `origin` : origine à laquelle le cœur lie la clé (DashScope, fournisseurs personnalisés) ;
    // le cerveau refuse de l'envoyer ailleurs.
    result: z.object({ value: z.string().nullable(), origin: z.string().optional() }),
  },
  // Sign-in state of a remote module (Task 16): never a token; `expiresAt` in seconds since
  // the epoch, `scopes` the granted ones.
  'oauth.status': {
    params: z.object({ slug: z.string().regex(/^[a-z]{2,16}$/) }),
    result: z.object({
      signedIn: z.boolean(),
      scopes: z.array(z.string()),
      expiresAt: z.number().int().nullable(),
    }),
  },
  // Builtin trigger actions (step 9): open the microphone as after the wake word, stop speaking or listening,
  // open the ask field, open the daily panel.
  'voice.listen': { params: noParams, result: ok },
  'voice.stop': { params: noParams, result: ok },
  'ui.ask_open': { params: noParams, result: ok },
  'ui.panel_open': { params: noParams, result: ok },
  /**
   * Apps and folders the event automations wait on. The core forwards `system.app_activated` only for these bundle
   * ids and `system.file_added` only for accepted folders; it never prompts (a folder the owner has not picked is
   * `needs_pick`).
   */
  'events.watch': {
    params: z.object({ apps: z.array(z.string().min(1).max(255)).max(16), folders: z.array(z.string().min(1).max(1024)).max(8) }).strict(),
    result: z.object({
      ok: z.literal(true),
      folders: z.array(
        z.object({
          path: z.string(),
          ok: z.boolean(),
          reason: z
            .enum(['needs_pick', 'access_denied', 'other_apps_data', 'external_volume', 'denied_path', 'missing', 'not_folder', 'too_broad'])
            .optional(),
        }),
      ),
    }),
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
  /** Accounts stored for exactly the host of the snapshot page (never a password). */
  'credentials.list': {
    params: z.object({ sessionId, snapshotId }).strict(),
    result: z.object({ accounts: z.array(z.string()) }),
  },
  /**
   * The core types the stored credential of `account` for the exact host of the snapshot page
   * (single https address, default port; both fields in a web area of that host): the account
   * into `usernameElement` if given, then the password into the real password field
   * `passwordElement`. Needs a Touch ID token bound to
   * `{tool: 'screen.fill_credential', params: {snapshotId, account, passwordElement}}`.
   */
  'screen.fill_credential': {
    params: z
      .object({
        sessionId,
        snapshotId,
        usernameElement: z.number().int().nonnegative().optional(),
        passwordElement: z.number().int().nonnegative(),
        account: z.string().min(1).max(254),
        approval,
      })
      .strict(),
    result: z.object({ changed: z.boolean() }),
  },
  /** The owner types a code in the bubble; the core types it into `element` (never the brain). */
  'screen.fill_from_user': {
    params: z
      .object({
        sessionId,
        snapshotId,
        element: z.number().int().nonnegative(),
        prompt: z.string().min(1).max(120),
      })
      .strict(),
    result: z.object({ filled: z.boolean() }),
  },
  /** Permission state, read without any prompt. */
  'screen.permissions': {
    params: noParams,
    result: z.object({ screenRecording: permissionState, accessibility: permissionState }),
  },
  /** Opens the (single) screen session of a turn; a new session ends the previous one. */
  'screen.session.start': {
    params: z.object({ turnId: z.string().min(1).max(128) }).strict(),
    result: z.object({ sessionId }),
  },
  'screen.session.end': {
    params: z.object({ sessionId }).strict(),
    result: ok,
  },
  /** Observes the screen. Only the latest snapshot is valid, for a single action. */
  'screen.observe': {
    params: z.object({ sessionId, image: z.boolean(), ax: z.boolean() }).strict(),
    result: z.object({
      snapshotId,
      app: z.object({ bundleId: z.string().nullable(), name: z.string() }),
      windowTitle: z.string().nullable(),
      url: z.string().nullable(),
      masked: z.boolean(),
      image: z
        .object({
          mime: z.literal('image/jpeg'),
          base64: z.string(),
          width: z.number().int().positive(),
          height: z.number().int().positive(),
          /** Captured area in global points: node frames map into image pixels through it. */
          region: rect,
        })
        .nullable(),
      ax: z.array(axNodeSchema).nullable(),
      axTruncated: z.boolean(),
    }),
  },
  /** Risk of an action as the core classifies it. */
  'screen.classify': {
    params: z.object({ sessionId, snapshotId, action: screenActionSchema }).strict(),
    result: z.object({ risk: screenRiskSchema, reason: z.string(), targetLabel: z.string().nullable() }),
  },
  /**
   * Runs one action. The core classifies it again and raises the risk to `declaredRisk`;
   * `consequential` needs a core-minted token (click or biometric) and `financial` a biometric
   * one, bound to `{tool: 'screen.act', params: {snapshotId, action}}`.
   */
  'screen.act': {
    params: z
      .object({
        sessionId,
        snapshotId,
        action: screenActionSchema,
        declaredRisk: screenRiskSchema.optional(),
        approval: approval.optional(),
      })
      .strict(),
    result: z.object({ changed: z.boolean(), globalRatio: z.number(), localRatio: z.number().nullable() }),
  },
} as const;

export type CoreMethodName = keyof typeof coreMethods;
