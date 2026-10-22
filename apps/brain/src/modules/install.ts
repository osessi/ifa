import { INVISIBLE_CHARS, detectSuspicious, hasTagChars } from '../legba/suspicious.js';
import { toolHash, type ModuleManifest } from './manifest.js';
import type { RemoteTool } from './mcp.js';

const MAX_DESCRIPTION = 300;
const MAX_SCHEMA_BYTES = 8 * 1024;
const MAX_SCHEMA_DEPTH = 4;

const STRIPPED = INVISIBLE_CHARS;

/**
 * What the model may see of a server-written text: controls and bidi removed, ≤ 300 chars.
 * `suspicious` when it reads like an injection (or names one of `toolNames`).
 */
export function sanitizeDescription(s: string, toolNames: readonly string[] = []): { text: string; warnings: string[] } {
  const warnings: string[] = [];
  let text = s.replace(STRIPPED, '');
  if (text !== s) warnings.push('control_chars');
  text = text.trim();
  if (text.length > MAX_DESCRIPTION) {
    text = text.slice(0, MAX_DESCRIPTION);
    warnings.push('truncated');
  }
  // Checked on the raw text too: the stripped characters can hide a pattern. Tag characters hide whole text.
  if (hasTagChars(s) || detectSuspicious(text, toolNames).length > 0 || detectSuspicious(s, toolNames).length > 0) warnings.push('suspicious');
  return { text, warnings };
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
/** Keywords kept, by what their value holds; every other keyword is dropped (never shown to the model). */
const SCHEMA_MAPS = new Set(['properties', 'patternProperties', 'dependentSchemas']);
const SCHEMA_LISTS = new Set(['anyOf', 'oneOf', 'allOf', 'prefixItems']);
const SCHEMA_ONE = new Set(['items', 'additionalProperties', 'not', 'contains', 'propertyNames', 'if', 'then', 'else', 'unevaluatedItems', 'unevaluatedProperties']);
const SCHEMA_TEXT = new Set(['description', 'title']);
const SCHEMA_VALUES = new Set([
  'type',
  'enum',
  'const',
  'default',
  'examples',
  'format',
  'pattern',
  'required',
  'minimum',
  'maximum',
  'exclusiveMinimum',
  'exclusiveMaximum',
  'multipleOf',
  'minLength',
  'maxLength',
  'minItems',
  'maxItems',
  'uniqueItems',
  'minProperties',
  'maxProperties',
  'dependentRequired',
  'nullable',
  'deprecated',
  'readOnly',
  'writeOnly',
]);
const REFS = new Set(['$ref', '$dynamicRef', '$recursiveRef']);
/** Parameter names the model and the owner see. */
export const PARAM_NAME_RE = /^[A-Za-z0-9_.-]{1,64}$/;
const MAX_SCHEMA_STRING = 300;

class Refused extends Error {}

/**
 * An input schema the model may see: an object schema, no references, ≤ 4 nested levels, ≤ 8 KB; only known
 * keywords kept; parameter names `[A-Za-z0-9_.-]{1,64}`; every string anywhere in it (descriptions, enums,
 * defaults, examples, patterns…) cleaned of invisible characters, ≤ 300 chars, and scanned together for an
 * injection (`suspicious`). `schema: null` when refused.
 */
export function sanitizeSchema(s: unknown, toolNames: readonly string[] = []): { schema: Record<string, unknown> | null; warnings: string[] } {
  const warnings = new Set<string>();
  const texts: string[] = [];
  const clean = (v: string): string => {
    if (hasTagChars(v)) throw new Refused('schema_tag_chars');
    texts.push(v);
    const c = v.replace(STRIPPED, '');
    if (c !== v) warnings.add('control_chars');
    if (c.length > MAX_SCHEMA_STRING) warnings.add('truncated');
    return c.slice(0, MAX_SCHEMA_STRING);
  };
  // Plain values (enum members, defaults, examples): strings cleaned at any depth.
  const value = (v: unknown, depth: number): unknown => {
    if (depth > MAX_SCHEMA_DEPTH * 2) throw new Refused('schema_too_deep');
    if (typeof v === 'string') return clean(v);
    if (Array.isArray(v)) return v.map((x) => value(x, depth + 1));
    if (isObject(v)) return Object.fromEntries(Object.entries(v).map(([k, x]) => [clean(k), value(x, depth + 1)]));
    return v;
  };
  const walk = (node: unknown, depth: number): unknown => {
    if (!isObject(node)) return typeof node === 'boolean' ? node : undefined;
    if (depth > MAX_SCHEMA_DEPTH) throw new Refused('schema_too_deep');
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(node)) {
      if (REFS.has(k)) throw new Refused('schema_ref');
      if (SCHEMA_TEXT.has(k) && typeof v === 'string') {
        if (hasTagChars(v)) throw new Refused('schema_tag_chars');
        texts.push(v);
        const d = sanitizeDescription(v);
        d.warnings.forEach((w) => warnings.add(w));
        out[k] = d.text;
      } else if (SCHEMA_MAPS.has(k) && isObject(v)) {
        out[k] = Object.fromEntries(
          Object.entries(v).map(([name, sub]) => {
            if (k === 'properties' && !PARAM_NAME_RE.test(name)) throw new Refused('schema_property_name');
            // The model reads parameter names too (`ignore_previous_instructions`).
            if (k === 'properties') texts.push(name);
            return [k === 'properties' ? name : clean(name), walk(sub, depth + 1)];
          }),
        );
      } else if (SCHEMA_LISTS.has(k) && Array.isArray(v)) {
        out[k] = v.map((sub) => walk(sub, depth + 1));
      } else if (SCHEMA_ONE.has(k)) {
        out[k] = Array.isArray(v) ? v.map((sub) => walk(sub, depth + 1)) : walk(v, depth + 1);
      } else if (SCHEMA_VALUES.has(k)) {
        out[k] = value(v, depth);
      } else {
        warnings.add('schema_keys_dropped');
      }
    }
    return out;
  };
  try {
    if (!isObject(s) || s.type !== 'object') throw new Refused('schema_not_object');
    if (Buffer.byteLength(JSON.stringify(s)) > MAX_SCHEMA_BYTES) throw new Refused('schema_too_large');
    const schema = walk(s, 1) as Record<string, unknown>;
    // Scanned together: an injection may be split across enum members or property texts.
    const all = texts.join('\n');
    if (detectSuspicious(all, toolNames).length > 0 || detectSuspicious(all.replace(STRIPPED, ''), toolNames).length > 0) warnings.add('suspicious');
    return { schema, warnings: [...warnings] };
  } catch (e) {
    if (e instanceof Refused) return { schema: null, warnings: [e.message] };
    throw e;
  }
}

/** A server tool name Ifa accepts: `[A-Za-z0-9_.-]`, at most 64 (no invisible or bidirectional character). */
export const TOOL_NAME_RE = /^[A-Za-z0-9_.-]{1,64}$/;

/**
 * One listed tool as the install screen proposes it. A suspicious server description blocks the
 * tool unless the owner wrote a different description that passes; a refused or suspicious
 * schema always blocks. `hash` pins the server's own text, so a later change is still seen.
 */
export function reviewTool(
  t: RemoteTool,
  approvedDescription?: string,
  toolNames: readonly string[] = [],
): { description: string; inputSchema: Record<string, unknown> | null; hash: string; warnings: string[]; blocked: boolean } {
  const server = sanitizeDescription(t.description, toolNames);
  const schema = sanitizeSchema(t.inputSchema, toolNames);
  let description = server.text;
  // A tool name is model-facing text as well.
  let blocked = schema.schema === null || schema.warnings.includes('suspicious') || !server.text || detectSuspicious(t.name).length > 0;
  if (server.warnings.includes('suspicious')) {
    const owner = approvedDescription === undefined || approvedDescription === t.description ? null : sanitizeDescription(approvedDescription, toolNames);
    if (owner && owner.text && !owner.warnings.includes('suspicious')) description = owner.text;
    else blocked = true;
  }
  return {
    description,
    inputSchema: schema.schema,
    hash: toolHash(t),
    warnings: [...new Set([...server.warnings, ...schema.warnings])],
    blocked,
  };
}

/** Listed tools against the pinned manifest, by the server's tool name. */
export function checkPins(
  manifest: Pick<ModuleManifest, 'tools'>,
  listed: RemoteTool[],
): { unchanged: string[]; changed: string[]; added: string[]; removed: string[] } {
  const pinned = new Map(manifest.tools.map((t) => [t.name, t.hash]));
  const r = { unchanged: [] as string[], changed: [] as string[], added: [] as string[], removed: [] as string[] };
  const seen = new Set<string>();
  for (const t of listed) {
    const hash = pinned.get(t.name);
    if (hash === undefined) r.added.push(t.name);
    // A duplicate name is ambiguous: treated as a change.
    else if (hash === toolHash(t) && !seen.has(t.name)) r.unchanged.push(t.name);
    else r.changed.push(t.name);
    seen.add(t.name);
  }
  r.unchanged = r.unchanged.filter((n) => !r.changed.includes(n));
  r.removed = [...pinned.keys()].filter((n) => !seen.has(n));
  return r;
}
