import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { z } from 'zod';
import type { ScreenAction } from '@ifa/protocol';
import { openDatabase, type Db } from '../src/db/open.js';
import type { GateCall } from '../src/legba/gate.js';
import { ScreenSessionState, openAppDecision, screenDecision } from '../src/legba/screen.js';
import { CATALOG } from '../src/tasks/catalog.js';
import { createSendGrant, revokeSendGrant, standingApproval, syncSendGrants } from '../src/tasks/grants.js';
import type { ToolSpec } from '../src/tools/types.js';
import { fakeScreenCore, type FakeScreenOptions } from './fakes/fakeScreenCore.js';
import { brainHarness, tick } from './fakes/brainRpc.js';
import { KEY_A, useTempDir } from './helpers.js';

// Expectations below use the macOS app ids and words (picked when the modules load).
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const tmp = useTempDir();
const { brain, ready } = brainHarness(tmp);
const dbs: Db[] = [];
afterEach(() => {
  for (const db of dbs.splice(0)) db.close();
});
const openDb = () => {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  dbs.push(db);
  return db;
};

const send: ScreenAction = { kind: 'click', target: { kind: 'element', id: 2 }, button: 'left', count: 1 };
const run = { automationId: 'auto-1', runId: 'run-1', sessionId: 'sess-1', tainted: false };

/** A gated call whose protected action is `approval` (like Legba's screen spec). */
function gateCall(approval?: { tool: string; params: Record<string, unknown> }): GateCall {
  const spec: ToolSpec<unknown, never> = {
    name: approval?.tool === 'screen.act' ? 'screen_action' : 'files_trash',
    description: 'x',
    risk: 'external',
    sideEffects: true,
    output: 'untrusted',
    input: z.unknown(),
    summarize: () => 'x',
    run: () => Promise.reject(new Error('never run')),
    ...(approval ? { approval: () => approval } : {}),
  };
  return { turnId: 't1', callId: 'c1', spec, input: {}, trigger: 'schedule', tainted: true };
}
const screenCall = () => gateCall({ tool: 'screen.act', params: { snapshotId: 'snap-1', action: send } });

const core = (o: Partial<FakeScreenOptions> = {}) => fakeScreenCore({ screens: { s: { nodes: [] } }, start: 's', ...o });
const auditRows = (db: Db) =>
  (db.raw.prepare("SELECT action, payload_json FROM audit_log WHERE action LIKE 'send_grant.%' ORDER BY id").all() as {
    action: string;
    payload_json: string;
  }[]).map((r) => ({ action: r.action, payload: JSON.parse(r.payload_json) as Record<string, unknown> }));

describe('standing send grants', () => {
  it('standing_only_asks_core_for_screen_act', async () => {
    const db = openDb();
    const c = core({ standing: () => ({ approved: true, token: 'grant-token', grantId: 'grant-1' }) });
    // Any other gated tool: `none`, without asking the core.
    expect(await standingApproval({ core: c, db }, gateCall({ tool: 'system.trash', params: { path: '/x' } }), run)).toBe('none');
    expect(await standingApproval({ core: c, db }, gateCall(), run)).toBe('none');
    expect(c.calls).toHaveLength(0);
    // A screen action: the core decides, and hands its token.
    expect(await standingApproval({ core: c, db }, screenCall(), { ...run, tainted: true })).toEqual({ approval: 'grant-token', grantId: 'grant-1' });
    expect(c.calls).toEqual([
      {
        method: 'grants.standing',
        params: { sessionId: 'sess-1', snapshotId: 'snap-1', action: send, automationId: 'auto-1', runId: 'run-1', tainted: true },
      },
    ]);
  });

  it('standing_none_when_core_refuses', async () => {
    const db = openDb();
    for (const reason of ['no_grant', 'text', 'recipient', 'rate']) {
      const c = core({ standing: () => ({ approved: false, reason }) });
      expect(await standingApproval({ core: c, db }, screenCall(), run)).toBe('none');
    }
    // A core error is not an approval either.
    const failing = core({
      standing: () => {
        throw new Error('boom');
      },
    });
    expect(await standingApproval({ core: failing, db }, screenCall(), run)).toBe('none');
    expect(auditRows(db).map((r) => r.payload.reason)).toEqual(['no_grant', 'text', 'recipient', 'rate', 'error']);
  });

  it('create_sends_catalog_keys_and_maps_refusal', async () => {
    const db = openDb();
    const whatsapp = CATALOG.find((a) => a.id === 'whatsapp')!;
    const c = core();
    const o = { automationId: 'auto-1', app: whatsapp, recipient: 'Maman', text: 'Bonjour', minGapMs: 86_400_000 };
    expect(await createSendGrant({ core: c, db }, o)).toEqual({ grantId: 'grant-1' });
    expect(c.calls[0]!.params.app).toEqual({ name: whatsapp.labelFr, keys: [...whatsapp.bundles, ...whatsapp.hosts] });
    expect(await createSendGrant({ core: core({ grantCreate: 'refused' }), db }, o)).toEqual({ error: 'refused' });
    const other = await createSendGrant({ core: c, db }, { ...o, app: { name: 'Signal', bundleId: 'org.whispersystems.signal-desktop' } });
    expect(other).toEqual({ grantId: 'grant-1' });
    expect(c.calls[1]!.params.app).toEqual({ name: 'Signal', keys: ['org.whispersystems.signal-desktop'] });
  });

  it('audit_has_ids_only', async () => {
    const db = openDb();
    const whatsapp = CATALOG.find((a) => a.id === 'whatsapp')!;
    const c = core({ standing: () => ({ approved: true, token: 'secret-token', grantId: 'grant-1' }) });
    await createSendGrant({ core: c, db }, { automationId: 'auto-1', app: whatsapp, recipient: 'Maman Awa', text: 'Bonjour Maman', minGapMs: 86_400_000 });
    await standingApproval({ core: c, db }, screenCall(), run);
    await standingApproval({ core: core({ standing: () => ({ approved: false, reason: 'text' }) }), db }, screenCall(), run);
    await revokeSendGrant({ core: c, db }, 'auto-1', 'deleted');
    await syncSendGrants({ core: c, db }, []);
    const rows = auditRows(db);
    expect(rows.map((r) => r.action)).toEqual(['send_grant.created', 'send_grant.approved', 'send_grant.refused', 'send_grant.revoked']);
    expect(rows.map((r) => r.payload)).toEqual([
      { automationId: 'auto-1', grantId: 'grant-1' },
      { automationId: 'auto-1', runId: 'run-1', grantId: 'grant-1' },
      { automationId: 'auto-1', runId: 'run-1', reason: 'text' },
      { automationId: 'auto-1', why: 'deleted' },
    ]);
    const all = JSON.stringify(rows);
    for (const secret of ['Maman', 'Bonjour', 'secret-token']) expect(all).not.toContain(secret);
  });

  it('first_action_waived_only_with_a_core_grant', () => {
    const ctx = { trigger: 'schedule' as const, firstAction: true };
    expect(screenDecision('navigate', ctx)).toBe('confirm');
    expect(screenDecision('navigate', { ...ctx, standingGrant: true })).toBe('allow');
    expect(screenDecision('input', { ...ctx, standingGrant: true })).toBe('allow');
    // A send still goes through Legba (the standing check); payments still ask Touch ID.
    expect(screenDecision('consequential', { ...ctx, standingGrant: true })).toBe('confirm');
    expect(screenDecision('financial', { ...ctx, standingGrant: true })).toBe('biometric');
  });

  it('owner_revoke_in_settings_is_audited', async () => {
    const b = brain();
    await ready(b);
    // The core revoked it on the owner's « Retirer » and says so, ids only.
    b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'grants.revoked', params: { automationId: 'auto-1' } }) + '\n');
    // Malformed: ignored.
    b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'grants.revoked', params: { automationId: 'a 1' } }) + '\n');
    for (let i = 0; i < 5; i++) await tick();
    expect(auditRows(b.ctx.db!)).toEqual([{ action: 'send_grant.revoked', payload: { automationId: 'auto-1', why: 'owner' } }]);
  });

  it('granted_run_opens_its_own_app', () => {
    // Owner ruling: a granted run opens its app by itself (the core opens only the grant's apps);
    // without a grant, opening an app keeps the owner-absent rule.
    expect(openAppDecision(new ScreenSessionState('schedule', { standingGrant: true }))).toBe('allow');
    expect(openAppDecision(new ScreenSessionState('schedule'))).toBe('confirm');
    expect(openAppDecision(new ScreenSessionState('text', { standingGrant: true }))).toBe('allow');
    const acted = new ScreenSessionState('schedule', { standingGrant: true });
    acted.markActed();
    expect(openAppDecision(acted)).toBe('allow');
  });
});
