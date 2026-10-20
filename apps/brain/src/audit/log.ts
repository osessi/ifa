import { createHash } from 'node:crypto';
import type { Db } from '../db/open.js';

export const GENESIS_HASH = '0'.repeat(64);

export interface AuditEntry {
  id: number;
  ts: number;
  actor: string;
  action: string;
  payloadJson: string;
  prevHash: string;
  hash: string;
}

interface AuditRow {
  id: number;
  ts: number;
  actor: string;
  action: string;
  payload_json: string;
  prev_hash: string;
  hash: string;
}

/** sha256 hex over JSON.stringify([prev_hash, ts, actor, action, payload_json]); unambiguous field boundaries. */
export function computeHash(prevHash: string, ts: number, actor: string, action: string, payloadJson: string): string {
  return createHash('sha256').update(JSON.stringify([prevHash, ts, actor, action, payloadJson])).digest('hex');
}

export function appendAudit(
  db: Db,
  entry: { actor: string; action: string; payload: unknown },
): AuditEntry {
  const append = db.raw.transaction((): AuditEntry => {
    const last = db.raw.prepare('SELECT hash FROM audit_log ORDER BY id DESC LIMIT 1').get() as
      | { hash: string }
      | undefined;
    const prevHash = last?.hash ?? GENESIS_HASH;
    const ts = Date.now();
    const payloadJson = JSON.stringify(entry.payload ?? null);
    const hash = computeHash(prevHash, ts, entry.actor, entry.action, payloadJson);
    const info = db.raw
      .prepare(
        'INSERT INTO audit_log (ts, actor, action, payload_json, prev_hash, hash) VALUES (?, ?, ?, ?, ?, ?)',
      )
      .run(ts, entry.actor, entry.action, payloadJson, prevHash, hash);
    return {
      id: Number(info.lastInsertRowid),
      ts,
      actor: entry.actor,
      action: entry.action,
      payloadJson,
      prevHash,
      hash,
    };
  });
  return append();
}

/** brokenAt is the id of the first row whose stored hash or prev_hash link does not verify. */
export function verifyAudit(db: Db): { ok: boolean; brokenAt: number | null } {
  let expectedPrev = GENESIS_HASH;
  for (const row of db.raw.prepare('SELECT * FROM audit_log ORDER BY id').iterate() as Iterable<AuditRow>) {
    const recomputed = computeHash(row.prev_hash, row.ts, row.actor, row.action, row.payload_json);
    if (row.prev_hash !== expectedPrev || row.hash !== recomputed) {
      return { ok: false, brokenAt: row.id };
    }
    expectedPrev = row.hash;
  }
  return { ok: true, brokenAt: null };
}
