import { z } from 'zod';
import { riskSchema } from './agentEvents.js';

/** Modules (« Bô », step 9): slugs, permissions and what the owner fills in to add one. */

/** A module's slug: its id, the `mod_<slug>_` tool prefix, its folder and its vault entries. */
export const MODULE_SLUG_RE = /^[a-z]{2,16}$/;
export const moduleSlugSchema = z.string().regex(MODULE_SLUG_RE);

const pathSchema = z.string().min(1).max(1024);

/** Absolute paths (`~` allowed). */
export const modulePermissionsSchema = z.object({
  network: z.union([
    z.literal('none'),
    z.literal('any'),
    z.object({ hosts: z.array(z.string().min(1).max(253)).max(16) }),
  ]),
  read: z.array(pathSchema).max(8),
  write: z.array(pathSchema).max(8),
});
export type ModulePermissions = z.infer<typeof modulePermissionsSchema>;

const nameSchema = z.string().min(1).max(60);
const LOOPBACK = new Set(['127.0.0.1', '[::1]', 'localhost']);
// The protocol package builds without DOM or Node typings; URL exists in every runtime it ships to.
const UrlCtor = (globalThis as unknown as { URL: new (s: string) => { protocol: string; hostname: string } }).URL;

/** What the owner fills in to add a module; never holds a secret value (only names). */
export const moduleDraftSchema = z.discriminatedUnion('kind', [
  z.object({
    kind: z.literal('mcp_stdio'),
    slug: moduleSlugSchema,
    name: nameSchema,
    command: z.string().min(1).max(512),
    args: z.array(z.string().max(512)).max(32),
    env: z
      .record(z.string().regex(/^[A-Z][A-Z0-9_]{0,63}$/), z.string().max(512))
      .refine((e) => Object.keys(e).length <= 16, 'too many variables'),
    secretNames: z.array(z.string().regex(/^[A-Z][A-Z0-9_]{0,63}$/)).max(8),
    permissions: modulePermissionsSchema,
  }),
  z
    .object({
      kind: z.literal('mcp_http'),
      slug: moduleSlugSchema,
      name: nameSchema,
      url: z.url().max(2048),
      local: z.boolean(),
      auth: z.discriminatedUnion('kind', [
        z.object({ kind: z.literal('none') }),
        z.object({
          kind: z.literal('header'),
          header: z.enum(['Authorization', 'X-Api-Key']),
          name: z.string().regex(/^[A-Z][A-Z0-9_]{0,63}$/),
          scheme: z.literal('Bearer').nullable(),
        }),
        z.object({
          kind: z.literal('oauth'),
          scopes: z.array(z.string().min(1).max(128)).max(16),
          clientId: z.string().min(1).max(256).nullable(),
        }),
      ]),
    })
    .refine(
      (d) => {
        const u = new UrlCtor(d.url);
        return u.protocol === 'https:' || (d.local && u.protocol === 'http:' && LOOPBACK.has(u.hostname));
      },
      { message: 'https only (http only for a local loopback server)', path: ['url'] },
    ),
  z.object({ kind: z.literal('ts'), slug: moduleSlugSchema, name: nameSchema, folder: pathSchema.startsWith('/') }),
]);
export type ModuleDraft = z.infer<typeof moduleDraftSchema>;
export type ModuleKind = ModuleDraft['kind'];

/** A tool a module's server announced, as the install card shows it (description and schema already sanitized). */
export const discoveredToolSchema = z.object({
  name: z.string().min(1).max(128),
  description: z.string().max(300),
  inputSchema: z.record(z.string(), z.unknown()),
  annotations: z.object({ readOnly: z.boolean().optional(), destructive: z.boolean().optional() }),
  warnings: z.array(z.string()),
  /** Proposed risk (owner decision 5: readOnly → read, destructive → irreversible, else external). */
  risk: riskSchema,
  /** The server or manifest says destructive: the risk cannot go below `irreversible`. */
  locked: z.boolean(),
});
export type DiscoveredTool = z.infer<typeof discoveredToolSchema>;

/** A TypeScript module's `module.json`, summarized for the install card. */
export const manifestSummarySchema = z.object({
  name: nameSchema,
  version: z.string().min(1).max(32),
  permissions: modulePermissionsSchema,
});
export type ManifestSummary = z.infer<typeof manifestSummarySchema>;

export const discoverySchema = z.object({
  tools: z.array(discoveredToolSchema).max(64),
  manifest: manifestSummarySchema.nullable(),
  warnings: z.array(z.string()),
  /** The runtime folder a local server is allowed to read, shown on the review card. */
  runtime: z.string().max(1024).nullable().optional(),
});
export type Discovery = z.infer<typeof discoverySchema>;

/** What the owner approved on the install card. */
export const installApprovalSchema = z.object({
  tools: z
    .array(
      z.object({
        name: z.string().min(1).max(128),
        exposed: z.boolean(),
        risk: riskSchema,
        description: z.string().min(1).max(300),
      }),
    )
    .max(64),
  permissions: modulePermissionsSchema,
  sourcePolicy: z.enum(['online', 'local', 'refuse']),
});
export type InstallApproval = z.infer<typeof installApprovalSchema>;

export const moduleViewSchema = z.object({
  id: z.string().min(1).max(64),
  kind: z.enum(['mcp_stdio', 'mcp_http', 'ts', 'builtin']),
  name: nameSchema,
  enabled: z.boolean(),
  builtin: z.boolean(),
  permissions: modulePermissionsSchema,
  tools: z.array(
    z.object({
      exposedName: z.string().min(1).max(64),
      name: z.string().min(1).max(128),
      risk: riskSchema,
      pinned: z.enum(['ok', 'changed', 'new']),
      locked: z.boolean().optional(),
    }),
  ),
  status: z.enum(['idle', 'running', 'failed', 'disabled', 'needs_approval', 'needs_sign_in']),
  /** What the owner filled in (no secret value): the settings' sign-in and details. Absent for built-ins. */
  draft: moduleDraftSchema.optional(),
  sourcePolicy: z.enum(['online', 'local', 'refuse']).optional(),
});
export type ModuleView = z.infer<typeof moduleViewSchema>;

/** RPC error code of the `modules.*` methods; the message is one of `moduleErrorSchema`. */
export const MODULE_ERROR_CODE = -32050;
export const moduleErrorSchema = z.enum([
  'slug_taken',
  'not_found',
  'invalid_manifest',
  'grant_refused',
  'start_failed',
  'auth_failed',
  'needs_sign_in',
  'tools_changed',
  'tool_blocked',
  'risk_too_low',
  'runtime_refused',
  'invalid_tools',
  'write_refused',
]);
export type ModuleError = z.infer<typeof moduleErrorSchema>;
