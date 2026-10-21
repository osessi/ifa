import { z } from 'zod';

/** Modules (« Bô », step 9): slugs, permissions and what the owner fills in to add one. */

/** A module's slug: its id, the `mod_<slug>_` tool prefix, its folder and its vault entries. */
export const MODULE_SLUG_RE = /^[a-z]{2,16}$/;
export const moduleSlugSchema = z.string().regex(MODULE_SLUG_RE);

const pathSchema = z.string().min(1).max(1024);

/** Absolute paths (`~` allowed). */
export const modulePermissionsSchema = z.object({
  network: z.union([z.literal('none'), z.literal('any'), z.object({ hosts: z.array(z.string().min(1).max(253)).max(16) })]),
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
