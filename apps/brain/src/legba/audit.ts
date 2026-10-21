import type { Risk } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { appendAudit } from '../audit/log.js';
import { redact } from '../log/redact.js';

/** Racines qui marquent une clé sensible, cherchées dans chaque mot de la clé. */
const SECRET_STEMS = ['key', 'token', 'pass', 'secret', 'credential', 'auth', 'cookie', 'session', 'bearer', 'private'];
/** Mots ordinaires qui contiennent une racine sans rien de secret. */
const ORDINARY_WORDS = new Set([
  'keyboard',
  'keyword',
  'keywords',
  'monkey',
  'author',
  'authors',
  'passage',
  'passages',
  'passenger',
  'passengers',
  'compass',
]);

/** Mots séparés par `_`, `-`, `.`, espace ou changement de casse ; un seul mot sensible suffit. */
function isSecretKey(k: string): boolean {
  return k
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .split(/[\s_.\-]+/)
    .map((w) => w.toLowerCase())
    .some((w) => !ORDINARY_WORDS.has(w) && SECRET_STEMS.some((stem) => w.includes(stem)));
}

const MAX_STRING_CHARS = 200;
const MAX_ARGS_BYTES = 1_024;
const MAX_DEPTH = 6;

const truncate = (s: string) => {
  const chars = Array.from(s);
  return chars.length > MAX_STRING_CHARS ? chars.slice(0, MAX_STRING_CHARS).join('') : s;
};

function scrub(value: unknown, depth: number): unknown {
  if (typeof value === 'string') return truncate(redact(value));
  if (value === null || typeof value === 'number' || typeof value === 'boolean') return value;
  if (typeof value !== 'object') return undefined;
  if (depth >= MAX_DEPTH) return '[…]';
  if (Array.isArray(value)) return value.map((v) => scrub(v, depth + 1) ?? null);
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(value)) {
    if (isSecretKey(k)) continue;
    const scrubbed = scrub(v, depth + 1);
    if (scrubbed !== undefined) out[truncate(redact(k))] = scrubbed;
  }
  return out;
}

const bytes = (v: unknown) => Buffer.byteLength(JSON.stringify(v) ?? 'null');

/**
 * Arguments d'un appel d'outil tels qu'ils entrent au journal d'audit : clés sensibles
 * (`key`, `token`, `pass`, `secret`…) retirées, secrets masqués, chaînes ≤ 200 caractères,
 * JSON ≤ 1 024 octets (au-delà, un aperçu tronqué du JSON).
 */
export function auditArgs(input: unknown): unknown {
  const scrubbed = scrub(input, 0) ?? null;
  if (bytes(scrubbed) <= MAX_ARGS_BYTES) return scrubbed;
  let preview = Array.from(JSON.stringify(scrubbed));
  for (;;) {
    const candidate = { truncated: true, preview: preview.join('') };
    const excess = bytes(candidate) - MAX_ARGS_BYTES;
    if (excess <= 0) return candidate;
    // Chaque caractère retiré ôte au moins un octet.
    preview = preview.slice(0, Math.max(0, preview.length - excess));
  }
}

/** Arguments as audited; `redacted` (content tools, `ToolSpec.redactArgs`): their length only. */
const toolArgs = (input: unknown, redacted?: boolean) =>
  redacted ? { redacted: true, length: (JSON.stringify(input) ?? '').length } : auditArgs(input);

export type DecisionKind = 'allow' | 'confirm' | 'biometric' | 'deny';

/** Avant de demander un clic ou la biométrie : la demande est journalisée même si rien ne suit. */
export function auditRequest(
  db: Db,
  r: {
    turnId: string;
    callId: string;
    tool: string;
    risk: Risk;
    decision: 'confirm' | 'biometric';
    trigger: string;
    tainted: boolean;
    input: unknown;
    redactArgs?: boolean;
  },
): void {
  const { input, redactArgs, ...rest } = r;
  appendAudit(db, { actor: 'agent', action: 'tool.request', payload: { ...rest, args: toolArgs(input, redactArgs) } });
}
export type DecisionOutcome = 'approved' | 'refused' | 'timeout' | 'unavailable' | 'error';

export function auditDecision(
  db: Db,
  d: {
    turnId: string;
    callId: string;
    tool: string;
    risk: Risk;
    decision: DecisionKind;
    outcome?: DecisionOutcome;
    reason?: 'denied_tool' | 'denied_target' | 'no_approval_action' | 'owner_absent';
    via?: 'voice';
    trigger: string;
    tainted: boolean;
    input: unknown;
    redactArgs?: boolean;
  },
): void {
  const { input, redactArgs, ...rest } = d;
  appendAudit(db, { actor: 'agent', action: 'tool.decision', payload: { ...rest, args: toolArgs(input, redactArgs) } });
}

export type ResultStatus = 'ok' | 'error' | 'denied' | 'refused' | 'timeout';

/** `error` : un code, jamais le contenu (message, sortie de l'outil). */
export function auditResult(
  db: Db,
  r: { callId: string; status: ResultStatus; durationMs: number; error?: string },
): void {
  appendAudit(db, { actor: 'agent', action: 'tool.result', payload: r });
}
