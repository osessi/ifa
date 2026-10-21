import { createHash } from 'node:crypto';
import type { Risk } from '@ifa/protocol';

// Minimal shapes Task 13 needs; Task 11 adds the zod schema, `kind`, `permissions` and `exposedName()`.

/** One tool as the owner approved it; `hash` pins the server's own name, description and schema. */
export interface ManifestTool {
  name: string;
  exposedName: string;
  description: string;
  risk: Risk;
  inputSchema: Record<string, unknown>;
  timeoutMs: number;
  hash: string;
}

export interface ModuleManifest {
  id: string;
  name: string;
  version: string;
  tools: ManifestTool[];
}

/** JSON with object keys sorted at every level. */
function canonical(v: unknown): string {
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

/** SHA-256 hex over the canonical JSON of what the server declared for the tool. */
export function toolHash(t: { name: string; description: string; inputSchema: unknown }): string {
  return createHash('sha256').update(canonical({ name: t.name, description: t.description, inputSchema: t.inputSchema })).digest('hex');
}
