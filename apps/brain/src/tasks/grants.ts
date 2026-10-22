import { ErrorCode, type ScreenAction, type coreMethods } from '@ifa/protocol';
import type { z } from 'zod';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import type { GateCall } from '../legba/gate.js';
import { RemoteError } from '../rpc/server.js';
import type { CoreClient } from '../tools/types.js';
import type { CatalogApp } from './catalog.js';

/**
 * Brain port of the standing send grants (step 5 Task 13). The grant lives in the core only: the
 * brain asks for one (the core shows its own card, then Touch ID), can only remove grants, and
 * at an automation's run asks the core whether one send matches. Audit rows carry ids only.
 */
export interface GrantDeps {
  core: CoreClient;
  db: Db;
}

/** An app a grant covers: a catalog app, or any app resolved by `apps.resolve`. */
export type SendGrantApp = CatalogApp | { name: string; bundleId: string };

export type RevokeWhy = 'deleted' | 'edited' | 'owner' | 'sync';

type StandingResult = z.output<(typeof coreMethods)['grants.standing']['result']>;

const audit = (db: Db, action: string, payload: Record<string, unknown>) => appendAudit(db, { actor: 'legba', action, payload });

/** Keys the core matches the front app against: catalog bundles and hosts, else the bundle id. */
function appOf(app: SendGrantApp): { name: string; keys: string[] } {
  return 'bundles' in app ? { name: app.labelFr, keys: [...app.bundles, ...app.hosts] } : { name: app.name, keys: [app.bundleId] };
}

/** Asks the core for a grant (its card, then Touch ID). Refused, cancelled or failed → `refused`. */
export async function createSendGrant(
  deps: GrantDeps,
  o: { automationId: string; app: SendGrantApp; recipient: string; text: string; minGapMs: number },
): Promise<{ grantId: string } | { error: 'refused' | 'invalid' }> {
  try {
    const r = (await deps.core.request('grants.create', {
      automationId: o.automationId,
      app: appOf(o.app),
      recipient: o.recipient,
      text: o.text,
      minGapMs: o.minGapMs,
    })) as { grantId: string };
    audit(deps.db, 'send_grant.created', { automationId: o.automationId, grantId: r.grantId });
    return { grantId: r.grantId };
  } catch (e) {
    const invalid = e instanceof RemoteError && e.code === ErrorCode.InvalidParams;
    return { error: invalid ? 'invalid' : 'refused' };
  }
}

export async function revokeSendGrant(deps: GrantDeps, automationId: string, why: Exclude<RevokeWhy, 'sync'>): Promise<void> {
  await deps.core.request('grants.revoke', { automationId });
  audit(deps.db, 'send_grant.revoked', { automationId, why });
}

/** A standing send went out during the run `runId` (`send_grant.used`, audited once `screen.act` succeeded). */
export function runSent(db: Db, runId: string): boolean {
  return (
    db.raw.prepare("SELECT 1 FROM audit_log WHERE action = 'send_grant.used' AND json_extract(payload_json, '$.runId') = ? LIMIT 1").get(runId) !== undefined
  );
}

/** The send the core's grant approved went out (`screen.act` returned). */
export function auditSent(db: Db, o: { automationId: string; runId: string; grantId: string }): void {
  audit(db, 'send_grant.used', o);
}

/** The core revoked a grant on the owner's « Retirer » in the settings (`grants.revoked`). */
export function auditOwnerRevoke(db: Db, automationId: string): void {
  audit(db, 'send_grant.revoked', { automationId, why: 'owner' satisfies RevokeWhy });
}

/** The core deletes every grant whose automation is not in `automationIds`; returns how many. */
export async function syncSendGrants(deps: GrantDeps, automationIds: readonly string[]): Promise<number> {
  const r = (await deps.core.request('grants.sync', { automationIds: [...automationIds] })) as { revoked: number };
  if (r.revoked > 0) audit(deps.db, 'send_grant.revoked', { why: 'sync', count: r.revoked });
  return r.revoked;
}

/**
 * Standing approval of a gated call on an automation's run: only a `screen.act` (its protected
 * action) is ever sent to the core; anything else is `none` without asking. Approved: the core's
 * single-use token, to pass to `screen.act` as `approval`. `tainted`: the turn's taint (the gate's
 * own flag is always true for screen content); it can only restrict.
 */
export async function standingApproval(
  deps: GrantDeps,
  call: GateCall,
  run: { automationId: string; runId: string; sessionId: string; tainted: boolean },
): Promise<{ approval: string; grantId: string } | 'none'> {
  const action = call.spec.approval?.(call.input);
  if (action?.tool !== 'screen.act') return 'none';
  const { snapshotId, action: screenAction } = action.params as { snapshotId: string; action: ScreenAction };
  const ids = { automationId: run.automationId, runId: run.runId };
  let r: StandingResult;
  try {
    r = (await deps.core.request('grants.standing', {
      sessionId: run.sessionId,
      snapshotId,
      action: screenAction,
      ...ids,
      tainted: run.tainted,
    })) as StandingResult;
  } catch {
    audit(deps.db, 'send_grant.refused', { ...ids, reason: 'error' });
    return 'none';
  }
  if (!r.approved) {
    audit(deps.db, 'send_grant.refused', { ...ids, reason: r.reason });
    return 'none';
  }
  // Approved only: `send_grant.used` waits for the act itself (`auditSent`).
  audit(deps.db, 'send_grant.approved', { ...ids, grantId: r.grantId });
  return { approval: r.token, grantId: r.grantId };
}
