import { z } from 'zod';
import { hardwareInfoSchema } from './hardware.js';
import { CALENDAR_MAX_RANGE_MS, calendarEventSchema, epochMsSchema, quietSignalsSchema } from './daily.js';
import { graphNodeIdSchema } from './memory.js';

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

/** JSON-RPC error of `grants.create` when the core refuses the grant (`data.reason: 'refused'`). */
export const GRANT_REFUSED = -32040;
/** Shortest gap between two runs a standing send grant may cover (15 min). */
export const MIN_GRANT_GAP_MS = 900_000;
/** Automation id of a standing send grant. */
export const grantAutomationIdSchema = z.string().regex(/^[A-Za-z0-9_-]{1,64}$/);
const automationRun = z.object({ automationId: grantAutomationIdSchema, runId: z.string().min(1).max(128) }).strict();
/** Why the core did not approve a standing send. */
export const standingRefusalSchema = z.enum(['no_grant', 'session', 'risk', 'app', 'recipient', 'text', 'tainted', 'rate', 'unreadable']);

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
/**
 * A sensitive app of a session (owner's per-source choice): `refuse` is never observed,
 * `local` only for an on-device model. Recognised by bundle id, page host (subdomains too) or
 * name in a window title. Only ever adds restrictions.
 */
export const sensitiveAppSchema = z
  .object({
    source: z.string().regex(/^[a-z_]{1,32}$/),
    bundles: z.array(z.string().regex(/^[A-Za-z0-9.-]{1,255}$/)).max(8),
    hosts: z
      .array(
        z
          .string()
          .max(253)
          .regex(/^[a-z0-9-]+(\.[a-z0-9-]+)*$/),
      )
      .max(8),
    names: z.array(z.string().min(1).max(40)).max(4),
    access: z.enum(['local', 'refuse']),
  })
  .strict();
export type SensitiveApp = z.infer<typeof sensitiveAppSchema>;
const snapshotId = z.string().min(1).max(160);
/** A watched banner source (`banners.watch`). */
export const bannerWatchRuleSchema = z
  .object({
    source: z.string().regex(/^[a-z_]{1,32}$/),
    names: z.array(z.string().min(1).max(40)).max(4),
    hosts: z
      .array(
        z
          .string()
          .max(253)
          .regex(/^[a-z0-9-]+(\.[a-z0-9-]+)*$/),
      )
      .max(4),
  })
  .strict();
export type BannerWatchRule = z.infer<typeof bannerWatchRuleSchema>;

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
  /** The owner's idle time and whether the Mac is locked or asleep (unattended screen reads); unknown → error. */
  'system.presence': {
    params: noParams,
    result: z.object({ idleMs: z.number().int().nonnegative(), locked: z.boolean() }),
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
  /** Opens the (single) screen session of a turn; a new session ends the previous one. `apps` adds the session's sensitive apps to the denied lists. */
  'screen.session.start': {
    params: z
      .object({
        turnId: z.string().min(1).max(128),
        apps: z.array(sensitiveAppSchema).max(16).optional(),
        /** Record the front app, to bring it back on an end with `restoreFront`. */
        restoreFront: z.boolean().optional(),
        /** An automation's run (step 5 Task 13): the core looks up its standing send grant. */
        automation: automationRun.optional(),
      })
      .strict(),
    /**
     * `standingGrant`: the core holds a grant for the automation; its session acts only in the
     * grant's app (any action elsewhere ends it, `outside_grant_app`).
     */
    result: z.object({ sessionId, standingGrant: z.boolean().optional() }),
  },
  'screen.session.end': {
    /**
     * `restoreFront`: a normal finish; the front app recorded at the start comes back unless
     * the session was cancelled or interrupted. Never set after an error.
     */
    params: z.object({ sessionId, restoreFront: z.boolean().optional() }).strict(),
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
      /** Source of the local-only app or page in front (`null`: none, or unknown). */
      source: z.string().nullable(),
      /** Only an on-device model may see this observation. */
      localOnly: z.boolean(),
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
  /**
   * Opens an https address in the owner's default browser: a trusted start (catalog address or
   * the owner's explicit `url`), never a model action. The core refuses anything but https, userinfo,
   * an invalid or local host (private, loopback, link-local, `.local`), a query over 512 bytes,
   * denied, refused and sensitive pages. A catalog start address (exact match, no search) opens at
   * once; any other needs `approval`, a core token for `{tool: 'screen.open_url', params: {url}}`
   * minted from the core's card showing the full address. The latest snapshot is stale afterwards.
   */
  'screen.open_url': {
    params: z.object({ sessionId, url: z.string().min(1).max(2048), approval: approval.optional() }).strict(),
    result: ok,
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
        /** `human`: type at a person's pace (70–220 ms per grapheme); `type` actions only. */
        pace: z.literal('human').optional(),
      })
      .strict(),
    result: z.object({ changed: z.boolean(), globalRatio: z.number(), localRatio: z.number().nullable() }),
  },
  /**
   * Standing send grant of an automation (step 5 Task 13): the core checks the request (no
   * denied, browser, password-manager or account app; no code-like text; text shown whole), shows
   * its own card in the bubble, and stores the grant only after the owner's click and Touch ID.
   * `keys`: bundle ids or https hosts of the app (catalog or `apps.resolve`). Errors:
   * `GRANT_REFUSED` (refused, cancelled, Touch ID declined) or invalid params.
   */
  'grants.create': {
    params: z
      .object({
        automationId: grantAutomationIdSchema,
        app: z.object({ name: z.string().min(1).max(80), keys: z.array(z.string().min(1).max(253)).min(1).max(4) }).strict(),
        recipient: z.string().min(1).max(80),
        text: z.string().min(1).max(1000),
        minGapMs: z.number().int().min(MIN_GRANT_GAP_MS),
      })
      .strict(),
    result: z.object({ grantId: z.string() }),
  },
  /** Deletes the grant of an automation (deleted or edited); idempotent. */
  'grants.revoke': {
    params: z.object({ automationId: grantAutomationIdSchema }).strict(),
    result: ok,
  },
  /** The core deletes every grant whose automation id is absent (the brain can only remove). */
  'grants.sync': {
    params: z.object({ automationIds: z.array(grantAutomationIdSchema).max(50) }).strict(),
    result: z.object({ revoked: z.number().int().nonnegative() }),
  },
  'grants.list': {
    params: noParams,
    result: z.object({
      items: z.array(
        z.object({
          automationId: z.string(),
          grantId: z.string(),
          appName: z.string(),
          createdAt: z.number(),
          lastUsedAt: z.number().nullable(),
        }),
      ),
    }),
  },
  /**
   * One send of an automation's run, matched by the core against its grant (app, recipient and
   * text read on screen, its own typed log, risk `send`/`enter_in_field`, untainted, unpaused,
   * rate). Approved: a single-use token for `{tool: 'screen.act', params: {snapshotId, action}}`.
   * Never shows a card. `tainted` can only restrict.
   */
  'grants.standing': {
    params: z
      .object({
        sessionId,
        snapshotId,
        action: screenActionSchema,
        automationId: grantAutomationIdSchema,
        runId: z.string().min(1).max(128),
        tainted: z.boolean(),
      })
      .strict(),
    result: z.discriminatedUnion('approved', [
      z.object({ approved: z.literal(true), token: approval, grantId: z.string() }),
      z.object({ approved: z.literal(false), reason: standingRefusalSchema }),
    ]),
  },
  /**
   * Sources whose notification banners the owner watches (step 5, Task 8), strictest first: the
   * first matching rule names the banner's source. An app banner matches by app name, a browser
   * banner only by its origin line (`hosts`, subdomains too). The core observes only while the
   * list is not empty and Accessibility is already granted (`active`), never prompts, and sends
   * each match as `notice.banner`.
   */
  'banners.watch': {
    params: z.object({ rules: z.array(bannerWatchRuleSchema).max(4) }).strict(),
    result: z.object({ ok: z.literal(true), active: z.boolean() }),
  },
  /** Folders the owner picked in the settings and macOS let Ifa read (the grants file); never a prompt. */
  'folders.granted': {
    params: noParams,
    result: z.object({ folders: z.array(z.string().min(1).max(1024)).max(8) }).strict(),
  },
  /**
   * Opens the memory window or the memory graph (Touch ID on the core side when the lock is on),
   * optionally focused on a node or a period. Opens only: no edit, no delete.
   */
  'ui.show_memory': {
    params: z
      .object({
        view: z.enum(['graph', 'list']),
        focus: graphNodeIdSchema.optional(),
        range: z
          .object({ from: z.number().int(), to: z.number().int() })
          .strict()
          .refine((r) => r.from < r.to, { message: 'expected from < to' })
          .optional(),
      })
      .strict()
      .refine((p) => p.focus === undefined || p.range === undefined, { message: 'focus and range are exclusive' }),
    result: z.object({ opened: z.boolean(), reason: z.enum(['locked', 'cancelled', 'unavailable']).nullable() }),
  },
} as const;

export type CoreMethodName = keyof typeof coreMethods;
