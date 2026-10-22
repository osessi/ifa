import { createHash } from 'node:crypto';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { z } from 'zod';
import type { AnyToolSpec } from '../tools/registry.js';
import { currentOs, type Os } from '../platform.js';
import { ToolError } from '../tools/types.js';
import { canonical } from './manifest.js';
import type { InstalledModule } from './store.js';
import type { ModuleSupervisor } from './supervisor.js';

/** Largest JSON of a module tool's arguments. */
export const MAX_MODULE_ARGS_BYTES = 16 * 1024;

/** What the tools need of the supervisor. */
export type ModuleConnections = Pick<ModuleSupervisor, 'connection' | 'pins' | 'moduleDir'>;

// The pinned JSON schema goes to the provider; the module validates its own arguments.
const argsSchema = z
  .record(z.string(), z.unknown())
  .refine((a) => Buffer.byteLength(JSON.stringify(a)) <= MAX_MODULE_ARGS_BYTES, 'arguments trop longs');

const SHOWN_MAX = 120;
const VALUE_MAX = 40;
const TARGET_VALUE_MAX = 80;
const TARGETS_MAX = 160;
const KEY_MAX = 32;
// What the action reaches: shown first and bounded (masked only when the key is secret-like too).
// Whole words of the key, like SECRET_KEY.
const TARGET_KEY =
  /(^|[^a-z0-9])(recipients?|to|cc|bcc|targets?|dest(ination)?s?|e?mails?|address(es)?|paths?|files?|folders?|dir(ectory)?|urls?|uri|channels?|phones?|accounts?|users?(name)?)([^a-z0-9]|$)/;
// Whole words of the key (camelCase, `_`, `-`, `.` split), so `author` or `compass` stay visible.
const SECRET_KEY =
  /(^|[^a-z0-9])(pass(word|wd|phrase|code)?|secret|token|api_?key|private_?key|auth(orization)?|cookies?|session(_?id)?|otp|pin|cvc|cvv|card(_?number)?)([^a-z0-9]|$)/;
const keyWords = (k: string) => k.replace(/([a-z0-9])([A-Z])/g, '$1_$2').toLowerCase();
const INVISIBLE = /[\p{Cc}\p{Cf}]/gu;

const clip = (s: string, max: number) => (s.length > max ? { text: s.slice(0, max - 1) + '…', cut: true } : { text: s, cut: false });

/**
 * The arguments as the owner sees them on the card: `key: value`, targets first, secret-looking
 * fields masked, invisible characters removed, values, targets and the whole bounded.
 * `cut`: something is not shown as it is (clipped, left out, masked or cleaned); the card then
 * needs a click bound to the exact arguments.
 */
export function argsView(args: Record<string, unknown>): { shown: string; cut: boolean } {
  const keys = Object.keys(args);
  const isTarget = (k: string) => TARGET_KEY.test(keyWords(k));
  const ordered = [...keys.filter(isTarget), ...keys.filter((k) => !isTarget(k))];
  const parts: string[] = [];
  let cut = false;
  let size = 0;
  let targetSize = 0;
  for (const k of ordered) {
    const target = isTarget(k);
    const v = args[k];
    // Secret wins over target: the value is masked, the key stays visible and the card is cut (a click).
    const secret = SECRET_KEY.test(keyWords(k));
    const raw = secret ? '•••' : typeof v === 'string' ? v : (JSON.stringify(v) ?? 'null');
    const cleanKey = k.replace(INVISIBLE, '');
    const cleanValue = raw.replace(INVISIBLE, '');
    const key = clip(cleanKey, KEY_MAX);
    const value = clip(cleanValue, target ? TARGET_VALUE_MAX : VALUE_MAX);
    const part = `${key.text}: ${value.text}`;
    const over = size + part.length > SHOWN_MAX;
    // Targets go past SHOWN_MAX (cut) up to their own cap; other fields stop there.
    if (target ? targetSize + part.length > TARGETS_MAX : over) {
      cut = true;
      break;
    }
    cut ||= over || secret || key.cut || value.cut || cleanKey !== k || cleanValue !== raw;
    parts.push(part);
    size += part.length + 2;
    if (target) targetSize += part.length + 2;
  }
  return { shown: parts.join(', ') + (parts.length < ordered.length ? ', …' : ''), cut };
}

const SCHEME = /^[a-z][a-z0-9+.-]*:\/\//i;
const EDGE_PUNCT = /^["'`(\[<,;]+|["'`)\]>,;]+$/g;

/**
 * Path-like values anywhere in the arguments, for Legba's denied paths: every token (split on
 * whitespace and `=`) holding `/` or `~`, and `file:` URLs. `~`, `~/…` and `$HOME/…` stay in the
 * `~` form Legba expands; `~user/…` is expanded; relative ones are resolved against `cwd` (the
 * module's folder) or skipped when there is none (a remote server's paths are its own). A value that
 * cannot be resolved (another variable, an unreadable `file:` URL) is returned as is: not
 * absolute, so Legba refuses it. Other URLs (`https://…`) are not paths. On Windows, `C:\…`, `d:/…` and
 * `\\server\share` are paths, `\` counts like `/`, `%USERPROFILE%` is `~` and other `%VAR%` stay as is (refused).
 */
export function pathArgs(args: Record<string, unknown>, cwd: string | null = null, home: string = os.homedir(), osName: Os = currentOs()): string[] {
  const paths: string[] = [];
  const winToken = (t: string) => {
    if (/^file:/i.test(t)) {
      try {
        return void paths.push(path.win32.normalize(fileURLToPath(t, { windows: true })));
      } catch {
        return void paths.push(t);
      }
    }
    if (SCHEME.test(t)) return;
    const profile = /^%USERPROFILE%(?=[\\/]|$)/i.exec(t);
    if (profile) return void paths.push('~' + t.slice(profile[0].length).replace(/\\/g, '/'));
    // A drive-relative `C:x` is kept too: not absolute, so Legba refuses it.
    if (/^%[^%]+%/.test(t) || /^[a-z]:/i.test(t) || t.startsWith('\\\\')) return void paths.push(t);
    const homeVar = /^\$(HOME|\{HOME\})(?=[\\/]|$)/.exec(t);
    if (homeVar) return void paths.push('~' + t.slice(homeVar[0].length).replace(/\\/g, '/'));
    if (t.startsWith('$') && (t.includes('/') || t.includes('\\'))) return void paths.push(t);
    if (t === '~' || t.startsWith('~/') || t.startsWith('~\\')) return void paths.push(t.replace(/\\/g, '/'));
    if (cwd && (t.includes('/') || t.includes('\\'))) paths.push(path.win32.resolve(cwd, t));
  };
  const token = (raw: string) => {
    const t = raw.replace(EDGE_PUNCT, '');
    if (osName === 'windows') return winToken(t);
    // Lists first (`a:b`, PATH-like), so each piece gets its own `$HOME`, `~` and `file:` handling below.
    if (/^file:/i.test(t)) {
      let p: string;
      try {
        p = fileURLToPath(t);
      } catch {
        return void paths.push(t);
      }
      return void p.split(':').filter(Boolean).forEach(token);
    }
    if (SCHEME.test(t)) return;
    if (t.includes(':')) return void t.split(':').filter(Boolean).forEach(token);
    const homeVar = /^\$(HOME|\{HOME\})(?=\/|$)/.exec(t);
    if (homeVar) return void paths.push('~' + t.slice(homeVar[0].length));
    if (!t.includes('/') && !t.includes('~')) return;
    if (t.startsWith('$')) paths.push(t);
    else if (t === '~' || t.startsWith('~/') || t.startsWith('/')) paths.push(t);
    else if (/^~[a-z_]/i.test(t)) {
      const user = /^~([a-z_][a-z0-9_.-]*)(\/.*)?$/i.exec(t);
      paths.push(user ? path.join(path.dirname(home), user[1], user[2] ?? '') : t);
    } else if (cwd && t.includes('/')) paths.push(path.resolve(cwd, t));
    // `~5 min`, `a~b`: text, not a path.
  };
  JSON.stringify(args, (_k, v: unknown) => {
    if (typeof v === 'string') v.split(/[\s=,;|]+/).filter(Boolean).forEach(token);
    return v;
  });
  return paths;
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
  const cwd = m.kind === 'mcp_http' ? null : sup.moduleDir(m.id);
  // A local HTTP server runs outside Ifa's sandbox: an argument that may name a path needs a click.
  const unsandboxed = m.config.kind === 'mcp_http' && m.config.local;
  const egress = m.kind === 'mcp_http' || m.manifest.permissions.network !== 'none';
  // `local`: what the module returns never reaches an online model.
  const flags = m.sourcePolicy === 'local' ? () => ({ tainted: true, localOnly: true }) : undefined;
  return m.manifest.tools
    .filter((t) => t.exposed !== false && t.inputSchema.type === 'object' && (!pins || pins.unchanged.includes(t.name)))
    .map((t): AnyToolSpec => {
      // Digests of arguments the gate is asking about; a run consumes its own.
      const asked = new Set<string>();
      const bound = (input: Record<string, unknown>) =>
        t.risk === 'irreversible' || argsView(input).cut || (unsandboxed && /[/~]/.test(JSON.stringify(input)));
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
        targets: (input: Record<string, unknown>) => ({ paths: pathArgs(input, cwd) }),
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
