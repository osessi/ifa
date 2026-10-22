import { createHash } from 'node:crypto';
import { z } from 'zod';
import { MODULE_SLUG_RE, modulePermissionsSchema, riskSchema } from '@ifa/protocol';

/** `module.json` of a TypeScript module, as its author wrote it (risks are claims: the owner decides at install). */
export const hostManifestSchema = z.object({
  name: z.string().min(1).max(60),
  version: z.string().min(1).max(32),
  entry: z.string().regex(/^[\w.-]+(\/[\w.-]+)*\.mjs$/),
  permissions: modulePermissionsSchema,
  tools: z
    .array(
      z.object({
        name: z.string().min(1).max(128),
        description: z.string().min(1).max(300),
        risk: riskSchema,
        input: z.record(z.string(), z.unknown()),
        export: z.string().regex(/^[A-Za-z_$][\w$]*$/),
        timeoutMs: z.number().int().min(1_000).max(120_000).optional(),
      }),
    )
    .max(64),
});
export type HostManifest = z.infer<typeof hostManifestSchema>;

export const MAX_MODULE_TOOLS = 64;
const EXPOSED_RE = /^mod_[a-z]{2,16}_[a-z0-9_]+$/;

/** One tool as the owner approved it; `hash` pins the server's own name, description and schema. */
export const manifestToolSchema = z.object({
  /** The server's own name. */
  name: z.string().min(1).max(128),
  /** What the model sees (`exposedName`). */
  exposedName: z.string().max(64).regex(EXPOSED_RE),
  description: z.string().min(1).max(300),
  risk: riskSchema,
  inputSchema: z.record(z.string(), z.unknown()),
  timeoutMs: z.number().int().min(1_000).max(120_000).default(30_000),
  hash: z.string().regex(/^[0-9a-f]{64}$/),
  /** `false`: pinned but kept from the model by the owner (absent: exposed). */
  exposed: z.boolean().optional(),
  /** The server or manifest said destructive: the risk never goes below `irreversible`. */
  destructive: z.boolean().optional(),
});
export type ManifestTool = z.output<typeof manifestToolSchema>;

export const grantMarkSchema = z.object({
  /** The path as the owner wrote it (`~` allowed). */
  from: z.string().min(1).max(1024),
  path: z.string().min(1).max(1024),
  dev: z.string().max(40).nullable(),
  ino: z.string().max(40).nullable(),
});
export type GrantMark = z.output<typeof grantMarkSchema>;

export const moduleManifestSchema = z
  .object({
    id: z.string().regex(MODULE_SLUG_RE),
    name: z.string().min(1).max(60),
    version: z.string().min(1).max(32),
    kind: z.enum(['mcp_stdio', 'mcp_http', 'ts']),
    permissions: modulePermissionsSchema,
    tools: z.array(manifestToolSchema).max(MAX_MODULE_TOOLS),
    /**
     * Each owner grant as checked on the owner's click (install, pin approval): its real path and the folder's
     * identity (`dev`/`ino`; null: it did not exist). A start only compares these, with one `stat` per grant.
     */
    grants: z.array(grantMarkSchema).max(16).optional(),
  })
  .refine((m) => m.tools.every((t) => t.exposedName.startsWith(`mod_${m.id}_`)), 'tool outside the module prefix')
  .refine((m) => new Set(m.tools.map((t) => t.exposedName)).size === m.tools.length, 'duplicate tool');
export type ModuleManifest = z.output<typeof moduleManifestSchema>;

/**
 * Name the model sees for a module tool: `mod_<slug>_` + the name lower-cased, anything outside
 * `[a-z0-9_]` turned into `_` (runs collapsed), the whole ≤ 64; `_2`, `_3`… when `taken`.
 */
export function exposedName(slug: string, name: string, taken: ReadonlySet<string>): string {
  if (!MODULE_SLUG_RE.test(slug)) throw new Error('invalid module slug');
  const prefix = `mod_${slug}_`;
  const tail = name.toLowerCase().replace(/[^a-z0-9_]+/g, '_').replace(/_+/g, '_').replace(/^_|_$/g, '') || 'tool';
  const base = (prefix + tail).slice(0, 64);
  if (!taken.has(base)) return base;
  for (let n = 2; ; n++) {
    const suffix = `_${n}`;
    const candidate = base.slice(0, 64 - suffix.length) + suffix;
    if (!taken.has(candidate)) return candidate;
  }
}

/** JSON with object keys sorted at every level. */
export function canonical(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(canonical).join(',')}]`;
  if (v && typeof v === 'object') {
    const o = v as Record<string, unknown>;
    return `{${Object.keys(o)
      .sort()
      .filter((k) => o[k] !== undefined)
      .map((k) => `${JSON.stringify(k)}:${canonical(o[k])}`)
      .join(',')}}`;
  }
  return JSON.stringify(v) ?? 'null';
}

/** SHA-256 hex over the canonical JSON of what the server declared for the tool (its annotations too, when any). */
export function toolHash(t: { name: string; description: string; inputSchema: unknown; annotations?: Record<string, unknown> }): string {
  const annotations = t.annotations && Object.keys(t.annotations).length > 0 ? t.annotations : undefined;
  return createHash('sha256').update(canonical({ name: t.name, description: t.description, inputSchema: t.inputSchema, annotations })).digest('hex');
}
