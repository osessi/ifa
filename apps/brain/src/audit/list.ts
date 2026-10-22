import type { AuditRow } from '@ifa/protocol';
import type { Db } from '../db/open.js';

const DEFAULT_LIMIT = 100;
const MAX_CODE_CHARS = 64;
const DECISION_OUTCOME: Record<string, string> = { deny: 'denied', allow: 'allowed' };

/** A short string code from the payload, or null (anything else never leaves the brain). */
function code(v: unknown): string | null {
  return typeof v === 'string' && v.length > 0 && v.length <= MAX_CODE_CHARS ? v : null;
}

function codes(payloadJson: string): Pick<AuditRow, 'tool' | 'trigger' | 'outcome' | 'risk'> {
  let p: Record<string, unknown> = {};
  try {
    const parsed: unknown = JSON.parse(payloadJson);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) p = parsed as Record<string, unknown>;
  } catch {
    // A row that does not parse still shows (its codes are null); `audit.verify` reports it.
  }
  const decision = code(p.decision);
  return {
    tool: code(p.tool),
    trigger: code(p.trigger),
    outcome: code(p.outcome) ?? code(p.status) ?? (decision ? (DECISION_OUTCOME[decision] ?? null) : null),
    risk: code(p.risk),
  };
}

/** One page of the audit log, newest first, without payload or hashes; `next` pages further back. */
export function listAudit(db: Db, p: { before?: number; limit?: number }): { rows: AuditRow[]; next: number | null } {
  const limit = p.limit ?? DEFAULT_LIMIT;
  const found = db.raw
    .prepare('SELECT id, ts, actor, action, payload_json FROM audit_log WHERE id < ? ORDER BY id DESC LIMIT ?')
    .all(p.before ?? Number.MAX_SAFE_INTEGER, limit + 1) as { id: number; ts: number; actor: string; action: string; payload_json: string }[];
  const rows = found.slice(0, limit).map((r) => ({ id: r.id, ts: r.ts, actor: r.actor, action: r.action, ...codes(r.payload_json) }));
  return { rows, next: found.length > limit ? rows[rows.length - 1].id : null };
}
