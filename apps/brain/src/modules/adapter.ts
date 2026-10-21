import { createHash } from 'node:crypto';
import { z } from 'zod';
import type { AnyToolSpec } from '../tools/registry.js';
import { ToolError } from '../tools/types.js';
import { canonical } from './manifest.js';
import type { InstalledModule } from './store.js';
import type { ModuleSupervisor } from './supervisor.js';

/** Largest JSON of a module tool's arguments. */
export const MAX_MODULE_ARGS_BYTES = 16 * 1024;

/** What the tools need of the supervisor. */
export type ModuleConnections = Pick<ModuleSupervisor, 'connection' | 'pins'>;

// The pinned JSON schema goes to the provider; the module validates its own arguments.
const argsSchema = z
  .record(z.string(), z.unknown())
  .refine((a) => Buffer.byteLength(JSON.stringify(a)) <= MAX_MODULE_ARGS_BYTES, 'arguments trop longs');

const SHOWN_MAX = 120;
const VALUE_MAX = 40;
const TARGET_VALUE_MAX = 80;
const KEY_MAX = 32;
// What the action reaches: shown first and never dropped.
const TARGET_KEY = /recipient|^(to|cc|bcc)$|target|dest|email|address|path|url|channel|phone|account|user/i;
const SECRET_KEY = /pass|secret|token|api.?key|auth|cookie|session|otp|^pin$|cvv|card/i;
const INVISIBLE = /[\p{Cc}\p{Cf}]/gu;

const clip = (s: string, max: number) => (s.length > max ? { text: s.slice(0, max - 1) + '…', cut: true } : { text: s, cut: false });

/**
 * The arguments as the owner sees them on the card: `key: value`, targets first and never left
 * out, secret-looking fields masked, invisible characters removed, values and the whole bounded.
 * `cut`: something is not shown in full (the card then needs a click bound to the exact arguments).
 */
export function argsView(args: Record<string, unknown>): { shown: string; cut: boolean } {
  const keys = Object.keys(args);
  const ordered = [...keys.filter((k) => TARGET_KEY.test(k)), ...keys.filter((k) => !TARGET_KEY.test(k))];
  const parts: string[] = [];
  let cut = false;
  let size = 0;
  for (const k of ordered) {
    const target = TARGET_KEY.test(k);
    const v = args[k];
    const raw = SECRET_KEY.test(k) ? '•••' : typeof v === 'string' ? v : (JSON.stringify(v) ?? 'null');
    const key = clip(k.replace(INVISIBLE, ''), KEY_MAX);
    const value = clip(raw.replace(INVISIBLE, ''), target ? TARGET_VALUE_MAX : VALUE_MAX);
    const part = `${key.text}: ${value.text}`;
    if (!target && size + part.length > SHOWN_MAX) {
      cut = true;
      break;
    }
    cut ||= key.cut || value.cut;
    parts.push(part);
    size += part.length + 2;
  }
  // shortcut: many target fields can make the view longer than SHOWN_MAX; the core bounds its card text.
  return { shown: parts.join(', ') + (cut && parts.length < ordered.length ? ', …' : ''), cut };
}

/** SHA-256 hex of the arguments' canonical JSON: what an approval is bound to. */
export const argsDigest = (args: Record<string, unknown>): string => createHash('sha256').update(canonical(args)).digest('hex');

/**
 * The tools an installed module gives the agent, each under Legba like any other: output untrusted
 * (wrapped, scanned, taints the turn), the owner-approved risk, `egress` when its arguments can
 * leave the machine. None when the module is off, failed, waiting for sign-in or its source is
 * refused; once the server's tools were checked against the pins, only the unchanged ones.
 */
export function moduleToolSpecs(m: InstalledModule, sup: ModuleConnections): AnyToolSpec[] {
  if (!m.enabled || m.sourcePolicy === 'refuse' || (m.status !== 'ok' && m.status !== 'needs_approval')) return [];
  const pins = sup.pins(m.id);
  const egress = m.kind === 'mcp_http' || m.manifest.permissions.network !== 'none';
  // `local`: what the module returns never reaches an online model.
  const flags = m.sourcePolicy === 'local' ? () => ({ tainted: true, localOnly: true }) : undefined;
  return m.manifest.tools
    .filter((t) => t.inputSchema.type === 'object' && (!pins || pins.unchanged.includes(t.name)))
    .map((t): AnyToolSpec => {
      // Digests of arguments the gate is asking about; a run consumes its own.
      const asked = new Set<string>();
      const bound = (input: Record<string, unknown>) => t.risk === 'irreversible' || argsView(input).cut;
      return {
        name: t.exposedName,
        description: t.description,
        risk: t.risk,
        sideEffects: true,
        egress,
        output: 'untrusted',
        source: `mod_${m.id}`,
        module: m.id,
        input: argsSchema,
        jsonSchema: t.inputSchema,
        timeoutMs: t.timeoutMs,
        ...(flags && { flags }),
        summarize: (input: Record<string, unknown>) => {
          const { shown } = argsView(input);
          return shown ? `${m.name} : ${t.name} (${shown})` : `${m.name} : ${t.name}`;
        },
        // Touch ID, or a click when the card cannot show everything: the core writes the text
        // from this action and its token is bound to the exact arguments' digest.
        approval: (input: Record<string, unknown>) => {
          if (!bound(input)) return null;
          const digest = argsDigest(input);
          asked.add(digest);
          return { tool: 'module.call', params: { module: m.name, tool: t.name, argsDigest: digest, shown: argsView(input).shown } };
        },
        run: async (input: Record<string, unknown>, ctx) => {
          if (bound(input) && !(ctx.approval && asked.delete(argsDigest(input)))) {
            throw new ToolError('approval_required', "L'accord de l'utilisateur est requis.");
          }
          const r = await (await sup.connection(m.id)).call(t.name, input, { signal: ctx.signal, timeoutMs: t.timeoutMs });
          if (r.isError) throw new ToolError('module_error', r.text || 'Le module a renvoyé une erreur.', { untrusted: true });
          return r.text === '' ? { ok: true } : r.text;
        },
      };
    });
}
