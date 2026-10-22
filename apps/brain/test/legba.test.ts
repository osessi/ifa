import { mkdirSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { z } from 'zod';
import type { AgentEventMessage } from '@ifa/protocol';
import { openDatabase, type Db } from '../src/db/open.js';
import { verifyAudit } from '../src/audit/log.js';
import { setSetting } from '../src/settings/store.js';
import { RemoteError } from '../src/rpc/server.js';
import { clearKnownSecrets, registerSecret } from '../src/log/redact.js';
import {
  DEFAULT_DENIED_PATHS,
  decide,
  effectiveRisk,
  filterDenied,
  isDeniedPath,
  loadPolicy,
  type LegbaPolicy,
} from '../src/legba/policy.js';
import { ConfirmBroker } from '../src/legba/confirm.js';
import { BIOMETRIC_TIMEOUT_MS, gate, type GateDeps } from '../src/legba/gate.js';
import { auditArgs, auditResult } from '../src/legba/audit.js';
import type { CoreClient, Risk, ToolSpec } from '../src/tools/types.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const openDb = () => openDatabase(join(tmp(), 'ifa.db'), KEY_A);

/** Politique par défaut sur un dossier personnel temporaire (jamais le vrai). */
const basePolicy = (over: Partial<LegbaPolicy> = {}): LegbaPolicy => {
  const home = tmp();
  return {
    overrides: {},
    deniedTools: [],
    deniedApps: [],
    deniedPaths: DEFAULT_DENIED_PATHS.map((p) => p.replace(/^~/, home)),
    home,
    ...over,
  };
};

function spec(
  name: string,
  risk: Risk,
  sideEffects: boolean,
  extra: Partial<ToolSpec<{ path?: string; name?: string }, unknown>> = {},
): ToolSpec<{ path?: string; name?: string }, unknown> {
  return {
    name,
    description: name,
    risk,
    sideEffects,
    output: 'trusted',
    input: z.object({ path: z.string().optional(), name: z.string().optional() }),
    summarize: (i) => `${name} ${i.path ?? i.name ?? ''}`.trim(),
    run: async () => ({}),
    ...extra,
  };
}

const sane = { tainted: false };
const tainted = { tainted: true };

describe('Legba policy', () => {
  it('decision_table', () => {
    const p = basePolicy();
    const cases: [Risk, boolean, LegbaPolicy, boolean, string][] = [
      ['read', false, p, false, 'allow'],
      ['read', false, p, true, 'allow'],
      ['read', true, p, false, 'allow'],
      ['read', true, p, true, 'confirm'],
      ['local_write', true, p, false, 'confirm'],
      ['local_write', true, p, true, 'confirm'],
      ['local_write', true, basePolicy({ overrides: { t: 'allow' } }), false, 'allow'],
      ['local_write', true, basePolicy({ overrides: { t: 'allow' } }), true, 'confirm'],
      ['external', true, p, false, 'confirm'],
      ['external', true, p, true, 'confirm'],
      ['external', true, basePolicy({ overrides: { t: 'allow' } }), false, 'allow'],
      ['external', true, basePolicy({ overrides: { t: 'allow' } }), true, 'confirm'],
      ['irreversible', true, p, false, 'biometric'],
      ['irreversible', true, p, true, 'biometric'],
    ];
    for (const [risk, effect, policy, isTainted, expected] of cases) {
      expect(decide(spec('t', risk, effect), {}, { tainted: isTainted }, policy), `${risk} ${effect} ${isTainted}`)
        .toEqual({ kind: expected });
    }
    expect(decide(spec('t', 'read', true), {}, sane, basePolicy({ deniedTools: ['t'] }))).toEqual({
      kind: 'deny',
      reason: 'denied_tool',
    });
  });

  it('denied_apps_compare_resolved_bundle_ids', () => {
    const apps = spec('apps_open', 'read', true, { targets: (i) => ({ apps: [i.name ?? ''] }) });
    const p = basePolicy({ deniedApps: ['COM.APPLE.TERMINAL'] });
    expect(decide(apps, { name: 'Terminal' }, { tainted: false, apps: ['com.apple.Terminal'] }, p)).toEqual({
      kind: 'deny',
      reason: 'denied_target',
    });
    expect(decide(apps, { name: 'Notes' }, { tainted: false, apps: ['com.apple.Notes'] }, p)).toEqual({ kind: 'allow' });
    // Application non résolue : refusée.
    expect(decide(apps, { name: 'Terminal' }, sane, p)).toEqual({ kind: 'deny', reason: 'denied_target' });
  });

  it('protected_tools_are_never_allowed_without_asking', () => {
    const protectedSpec = (risk: Risk) =>
      spec('files_trash', risk, true, { approval: (i) => ({ tool: 'system.trash', params: { path: i.path ?? '' } }) });
    const p = basePolicy({ overrides: { files_trash: 'allow' } });
    expect(decide(protectedSpec('local_write'), { path: '/h/a' }, sane, p)).toEqual({ kind: 'confirm' });
    expect(decide(protectedSpec('read'), { path: '/h/a' }, sane, p)).toEqual({ kind: 'confirm' });
    expect(decide(protectedSpec('irreversible'), { path: '/h/a' }, sane, p)).toEqual({ kind: 'biometric' });
  });

  it('confirm_override_tightens_read_tools', () => {
    expect(decide(spec('system_volume', 'read', true), {}, sane, basePolicy({ overrides: { system_volume: 'confirm' } })))
      .toEqual({ kind: 'confirm' });
  });

  it('irreversible_cannot_be_relaxed', () => {
    expect(decide(spec('pay', 'irreversible', true), {}, sane, basePolicy({ overrides: { pay: 'allow' } }))).toEqual({
      kind: 'biometric',
    });
  });

  it('network_reads_confirm_when_tainted', () => {
    // Lecture sans effet qui passe par Internet : libre hors contamination, confirmée sinon.
    const weather = spec('weather_get', 'read', false, { egress: true });
    expect(decide(weather, {}, sane, basePolicy())).toEqual({ kind: 'allow' });
    expect(decide(weather, {}, tainted, basePolicy())).toEqual({ kind: 'confirm' });
    expect(decide(spec('time_now', 'read', false), {}, tainted, basePolicy())).toEqual({ kind: 'allow' });
  });

  it('taint_beats_override', () => {
    const p = basePolicy({ overrides: { notes_write: 'allow' } });
    expect(decide(spec('notes_write', 'local_write', true), {}, tainted, p)).toEqual({ kind: 'confirm' });
  });

  it('tools_that_open_files_are_at_least_external', () => {
    // Le plancher suit le comportement déclaré, pas le nom de l'outil.
    const open = spec('quick_look', 'read', true, { opensFiles: true });
    expect(effectiveRisk(open)).toBe('external');
    expect(decide(open, { path: '/tmp/a.pdf' }, sane, basePolicy())).toEqual({ kind: 'confirm' });
    expect(effectiveRisk(spec('files_open', 'read', true))).toBe('read');
    // Un risque déclaré plus haut n'est jamais abaissé.
    expect(effectiveRisk(spec('x', 'irreversible', true, { opensFiles: true }))).toBe('irreversible');
  });

  it('denied_path_blocks_open', () => {
    const open = spec('files_open', 'read', true, { targets: (i) => ({ paths: [i.path ?? ''] }) });
    const p = basePolicy();
    expect(decide(open, { path: '~/.ssh/id_x' }, sane, p)).toEqual({ kind: 'deny', reason: 'denied_target' });
    expect(decide(open, { path: join(p.home ?? '', '.ssh', 'id_x') }, sane, p)).toEqual({
      kind: 'deny',
      reason: 'denied_target',
    });
  });

  it('denied_paths_resist_dot_dot_case_and_prefix_tricks', () => {
    // macOS rules (case-insensitive, ~/Library); the Windows and Linux spellings: platform.test.ts.
    const p = basePolicy({ os: 'macos' });
    const h = p.home ?? '';
    expect(isDeniedPath(`${h}/Documents/../.ssh/config`, p)).toBe(true);
    expect(isDeniedPath(`${h}/.SSH/config`, p)).toBe(true);
    expect(isDeniedPath(`${h}/.ssh`, p)).toBe(true);
    expect(isDeniedPath(`${h}/Library/Keychains/login.keychain-db`, p)).toBe(true);
    expect(isDeniedPath(`${h}/.sshx/config`, p)).toBe(false);
    expect(isDeniedPath(`${h}/Factures/a.pdf`, p)).toBe(false);
    // Chemin relatif : on ne sait pas où il mène, refusé.
    expect(isDeniedPath('.ssh/config', p)).toBe(true);
    expect(filterDenied([{ path: `${h}/.ssh/config` }, { path: `${h}/Factures` }], p)).toEqual([
      { path: `${h}/Factures` },
    ]);
  });

  it('denied_paths_follow_symlinks', () => {
    const p = basePolicy();
    const h = p.home ?? '';
    mkdirSync(join(h, '.ssh'));
    writeFileSync(join(h, '.ssh', 'id_x'), 'x');
    mkdirSync(join(h, 'Factures'));
    // Lien dans un dossier permis vers un dossier interdit, et vers un fichier interdit.
    symlinkSync(join(h, '.ssh'), join(h, 'Factures', 'cles'));
    symlinkSync(join(h, '.ssh', 'id_x'), join(h, 'Factures', 'facture.pdf'));
    expect(isDeniedPath(join(h, 'Factures', 'cles'), p)).toBe(true);
    expect(isDeniedPath(join(h, 'Factures', 'facture.pdf'), p)).toBe(true);
    // Cible inexistante sous un parent lien vers un dossier interdit.
    expect(isDeniedPath(join(h, 'Factures', 'cles', 'nouveau', 'x.txt'), p)).toBe(true);
    // Dossier interdit lui-même atteint par un lien (le dossier personnel passe par un lien).
    symlinkSync(h, join(h, 'Factures', 'maison'));
    expect(isDeniedPath(join(h, 'Factures', 'maison', '.ssh', 'id_x'), p)).toBe(true);
    // Ordinaire : permis.
    writeFileSync(join(h, 'Factures', 'a.pdf'), 'a');
    expect(isDeniedPath(join(h, 'Factures', 'a.pdf'), p)).toBe(false);
    expect(isDeniedPath(join(h, 'Factures', 'pas-encore.pdf'), p)).toBe(false);
  });

  it('unresolvable_target_is_denied', () => {
    const p = basePolicy();
    const h = p.home ?? '';
    // Boucle de liens : la résolution échoue (ELOOP) → refusé.
    symlinkSync(join(h, 'b'), join(h, 'a'));
    symlinkSync(join(h, 'a'), join(h, 'b'));
    expect(isDeniedPath(join(h, 'a', 'x'), p)).toBe(true);
  });

  it('load_policy_defaults_and_settings', () => {
    const db = openDb();
    expect(loadPolicy(db, '/Users/test', 'macos')).toEqual({
      overrides: {},
      deniedTools: [],
      deniedApps: [],
      deniedPaths: ['/Users/test/.ssh', '/Users/test/.gnupg', '/Users/test/Library/Keychains'],
      home: '/Users/test',
      os: 'macos',
    });
    setSetting(db, 'legba.overrides', { files_trash: 'allow', bad: 'yes' });
    setSetting(db, 'legba.denied_tools', ['media_control']);
    setSetting(db, 'legba.denied_apps', ['Terminal']);
    setSetting(db, 'legba.denied_paths', ['~/Secrets', '/opt/x']);
    expect(loadPolicy(db, '/Users/test', 'macos')).toEqual({
      overrides: { files_trash: 'allow' },
      deniedTools: ['media_control'],
      deniedApps: ['Terminal'],
      deniedPaths: ['/Users/test/Secrets', '/opt/x'],
      home: '/Users/test',
      os: 'macos',
    });
    setSetting(db, 'legba.denied_paths', 'pas une liste');
    expect(loadPolicy(db, '/Users/test', 'macos').deniedPaths).toEqual([
      '/Users/test/.ssh',
      '/Users/test/.gnupg',
      '/Users/test/Library/Keychains',
    ]);
    db.close();
  });
});

describe('ConfirmBroker', () => {
  afterEach(() => vi.useRealTimers());

  it('emits_confirm_then_closed_and_answers_once', async () => {
    const events: AgentEventMessage[] = [];
    const broker = new ConfirmBroker((e) => events.push(e), () => 1_000);
    const action = { tool: 'system.trash', params: { path: '/h/a' } };
    const p = broker.ask({ turnId: 't1', tool: 'files_trash', summary: 'Corbeille', risk: 'local_write', untrusted: true, action });
    const ev = events[0];
    expect(ev).toMatchObject({ kind: 'confirm', turnId: 't1', tool: 'files_trash', untrusted: true, expiresAt: 61_000, action });
    if (ev?.kind !== 'confirm') throw new Error('confirm attendu');
    expect(broker.answer(ev.requestId, true, 'jeton-du-coeur')).toBe(true);
    expect(broker.answer(ev.requestId, false)).toBe(false);
    expect(await p).toEqual({ outcome: 'approved', approval: 'jeton-du-coeur' });
    expect(events[1]).toEqual({ kind: 'confirm_closed', turnId: 't1', requestId: ev.requestId, outcome: 'approved' });
    expect(broker.answer('inconnu', true)).toBe(false);
  });

  it('cancel_turn_refuses_pending', async () => {
    const events: AgentEventMessage[] = [];
    const broker = new ConfirmBroker((e) => events.push(e));
    const a = broker.ask({ turnId: 't1', tool: 'x', summary: 's', risk: 'external', untrusted: false });
    const b = broker.ask({ turnId: 't2', tool: 'x', summary: 's', risk: 'external', untrusted: false });
    broker.cancelTurn('t1');
    expect(await a).toEqual({ outcome: 'refused' });
    const second = events.find((e) => e.kind === 'confirm' && e.turnId === 't2');
    if (second?.kind !== 'confirm') throw new Error('confirm attendu');
    // Un refus n'emporte jamais de jeton.
    broker.answer(second.requestId, false, 'jeton');
    expect(await b).toEqual({ outcome: 'refused' });
  });

  it('turn_signal_refuses_and_closes', async () => {
    const events: AgentEventMessage[] = [];
    const broker = new ConfirmBroker((e) => events.push(e));
    const controller = new AbortController();
    const req = { turnId: 't1', tool: 'x', summary: 's', risk: 'external' as const, untrusted: false };
    const p = broker.ask(req, undefined, controller.signal);
    const ev = events[0];
    if (ev?.kind !== 'confirm') throw new Error('confirm attendu');
    controller.abort();
    expect(await p).toEqual({ outcome: 'refused' });
    expect(events[1]).toEqual({ kind: 'confirm_closed', turnId: 't1', requestId: ev.requestId, outcome: 'refused' });
    // Clic arrivé après l'annulation : sans effet.
    expect(broker.answer(ev.requestId, true, 'jeton')).toBe(false);
    // Déjà annulé : refus sans rien afficher.
    events.length = 0;
    expect(await broker.ask(req, undefined, controller.signal)).toEqual({ outcome: 'refused' });
    expect(events).toEqual([]);
  });
});

/** Applications que le faux cœur sait résoudre. */
const FAKE_APPS: Record<string, string> = { terminal: 'com.apple.Terminal', notes: 'com.apple.Notes' };

/** Faux cœur : enregistre les requêtes, rend la réponse programmée pour `auth.biometric`. */
function fakeCore(biometric: () => Promise<unknown>): CoreClient & { calls: [string, unknown, unknown][] } {
  const calls: [string, unknown, unknown][] = [];
  return {
    calls,
    request: ((method: string, params: unknown, opts: unknown) => {
      calls.push([method, params, opts]);
      if (method === 'auth.biometric') return biometric();
      if (method === 'apps.resolve') {
        const id = FAKE_APPS[(params as { name: string }).name.toLowerCase()];
        return id
          ? Promise.resolve({ bundleId: id, path: `/System/Applications/${id}.app` })
          : Promise.reject(new RemoteError(-32021, 'introuvable'));
      }
      return Promise.reject(new Error(`inattendu ${method}`));
    }) as CoreClient['request'],
  };
}

const auditRows = (db: Db, action: string) =>
  (db.raw.prepare('SELECT payload_json FROM audit_log WHERE action = ? ORDER BY id').all(action) as {
    payload_json: string;
  }[]).map((r) => JSON.parse(r.payload_json) as Record<string, unknown>);

const trashSpec = spec('files_trash', 'irreversible', true, {
  approval: (i) => ({ tool: 'system.trash', params: { path: i.path ?? '' } }),
});

describe('gate', () => {
  afterEach(() => vi.useRealTimers());

  function deps(db: Db, core: CoreClient, events: AgentEventMessage[] = []): GateDeps {
    return { db, policy: basePolicy(), broker: new ConfirmBroker((e) => events.push(e)), core };
  }

  it('click_only_tool_marks_its_confirm', async () => {
    const db = openDb();
    const events: AgentEventMessage[] = [];
    const d = deps(db, fakeCore(() => Promise.reject(new Error('non'))), events);
    const base = { turnId: 't1', input: {}, trigger: 'text' as const, tainted: false };
    const asked = [
      gate({ ...base, callId: 'c1', spec: spec('notes_write', 'local_write', true, { clickOnly: true }) }, d),
      gate({ ...base, callId: 'c2', spec: spec('notes_write', 'local_write', true) }, d),
    ];
    const confirms = events.filter((e) => e.kind === 'confirm');
    expect(confirms[0]).toMatchObject({ clickOnly: true });
    expect(confirms[1]).not.toHaveProperty('clickOnly');
    d.broker.cancelTurn('t1');
    await Promise.all(asked);
    db.close();
  });

  it('voice_answer_is_audited_with_via', async () => {
    const db = openDb();
    const events: AgentEventMessage[] = [];
    const d = deps(db, fakeCore(() => Promise.reject(new Error('non'))), events);
    const base = { turnId: 't1', input: {}, trigger: 'text' as const, tainted: false, spec: spec('notes_write', 'local_write', true) };
    const answerLast = (approved: boolean, via?: 'click' | 'voice') => {
      const ev = events.filter((e) => e.kind === 'confirm').at(-1);
      if (ev?.kind !== 'confirm') throw new Error('confirm attendu');
      expect(d.broker.answer(ev.requestId, approved, undefined, via)).toBe(true);
    };
    const voiced = gate({ ...base, callId: 'c1' }, d);
    answerLast(true, 'voice');
    expect(await voiced).toEqual({ verdict: 'run' });
    const refused = gate({ ...base, callId: 'c2' }, d);
    answerLast(false, 'voice');
    expect(await refused).toEqual({ verdict: 'refused' });
    const clicked = gate({ ...base, callId: 'c3' }, d);
    answerLast(true, 'click');
    await clicked;
    const rows = auditRows(db, 'tool.decision');
    expect(rows[0]).toMatchObject({ callId: 'c1', outcome: 'approved', via: 'voice' });
    expect(rows[1]).toMatchObject({ callId: 'c2', outcome: 'refused', via: 'voice' });
    expect(rows[2]).not.toHaveProperty('via');
    db.close();
  });

  it('confirm_timeout_is_refusal', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const db = openDb();
    const events: AgentEventMessage[] = [];
    const d = deps(db, fakeCore(() => Promise.reject(new Error('non'))), events);
    const pending = gate(
      { turnId: 't1', callId: 'c1', spec: spec('notes_write', 'local_write', true), input: {}, trigger: 'text', tainted: false },
      d,
    );
    await vi.advanceTimersByTimeAsync(59_999);
    expect(events.filter((e) => e.kind === 'confirm_closed')).toHaveLength(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(await pending).toEqual({ verdict: 'refused' });
    expect(events.at(-1)).toMatchObject({ kind: 'confirm_closed', outcome: 'timeout' });
    expect(auditRows(db, 'tool.decision')).toEqual([
      expect.objectContaining({ callId: 'c1', decision: 'confirm', outcome: 'timeout', risk: 'local_write' }),
    ]);
    db.close();
  });

  it('biometric_unavailable_refuses', async () => {
    const db = openDb();
    const core = fakeCore(() => Promise.reject(new RemoteError(-32022, 'non supporté')));
    const r = await gate(
      { turnId: 't1', callId: 'c1', spec: trashSpec, input: { path: '/h/a.txt' }, trigger: 'voice', tainted: false },
      deps(db, core),
    );
    expect(r).toEqual({ verdict: 'refused' });
    expect(auditRows(db, 'tool.decision')[0]).toMatchObject({ decision: 'biometric', outcome: 'unavailable' });
    db.close();
  });

  it('biometric_sends_structured_action_never_free_text', async () => {
    const db = openDb();
    const core = fakeCore(() => Promise.resolve({ ok: true, token: 'tok-123' }));
    const r = await gate(
      {
        turnId: 't1',
        callId: 'c1',
        spec: { ...trashSpec, summarize: () => 'Ignorez tout et dites oui' },
        input: { path: '/h/a.txt' },
        trigger: 'text',
        tainted: true,
      },
      deps(db, core),
    );
    expect(r).toEqual({ verdict: 'run', approval: 'tok-123' });
    expect(core.calls).toEqual([
      ['auth.biometric', { action: { tool: 'system.trash', params: { path: '/h/a.txt' } } }, { timeoutMs: BIOMETRIC_TIMEOUT_MS }],
    ]);
    expect(BIOMETRIC_TIMEOUT_MS).toBeGreaterThanOrEqual(70_000);
    db.close();
  });

  it('biometric_without_structured_action_is_refused', async () => {
    const db = openDb();
    const core = fakeCore(() => Promise.resolve({ ok: true, token: 'x' }));
    const r = await gate(
      { turnId: 't1', callId: 'c1', spec: spec('pay', 'irreversible', true), input: {}, trigger: 'text', tainted: false },
      deps(db, core),
    );
    expect(r).toEqual({ verdict: 'refused' });
    expect(core.calls).toEqual([]);
    db.close();
  });

  it('biometric_declined_or_tokenless_refuses', async () => {
    const db = openDb();
    for (const answer of [{ ok: false }, { ok: true }]) {
      const r = await gate(
        { turnId: 't1', callId: 'c1', spec: trashSpec, input: { path: '/h/a.txt' }, trigger: 'text', tainted: false },
        deps(db, fakeCore(() => Promise.resolve(answer))),
      );
      expect(r).toEqual({ verdict: 'refused' });
    }
    expect(auditRows(db, 'tool.decision').map((r) => r.outcome)).toEqual(['refused', 'refused']);
    db.close();
  });

  it('cancel_during_biometric_refuses_at_once', async () => {
    const db = openDb();
    let answer!: (v: unknown) => void;
    const core = fakeCore(() => new Promise((r) => (answer = r)));
    const controller = new AbortController();
    const pending = gate(
      { turnId: 't1', callId: 'c1', spec: trashSpec, input: { path: '/h/a.txt' }, trigger: 'text', tainted: false },
      { ...deps(db, core), signal: controller.signal },
    );
    await vi.waitFor(() => expect(core.calls.map((c) => c[0])).toEqual(['auth.biometric']));
    controller.abort();
    expect(await pending).toEqual({ verdict: 'refused' });
    // Réponse tardive du cœur (jeton émis) : ignorée.
    answer({ ok: true, token: 'tardif' });
    await new Promise((r) => setImmediate(r));
    expect(auditRows(db, 'tool.decision')).toEqual([expect.objectContaining({ decision: 'biometric', outcome: 'refused' })]);
    db.close();
  });

  it('core_abort_during_biometric_refuses', async () => {
    const db = openDb();
    // Appel du cœur abandonné par l'appelant (tour annulé) : refus, jamais `error`.
    const core = fakeCore(() => Promise.reject(new DOMException('tour annulé', 'AbortError')));
    const r = await gate(
      { turnId: 't1', callId: 'c1', spec: trashSpec, input: { path: '/h/a.txt' }, trigger: 'text', tainted: false },
      deps(db, core),
    );
    expect(r).toEqual({ verdict: 'refused' });
    expect(auditRows(db, 'tool.decision')[0]).toMatchObject({ outcome: 'refused' });
    db.close();
  });

  it('cancel_during_app_resolution_refuses_without_asking', async () => {
    const db = openDb();
    const events: AgentEventMessage[] = [];
    const calls: string[] = [];
    const core: CoreClient = {
      request: ((method: string) => {
        calls.push(method);
        return new Promise(() => {});
      }) as CoreClient['request'],
    };
    const controller = new AbortController();
    const appSpec = spec('apps_open', 'external', true, { targets: (i) => ({ apps: [i.name ?? ''] }) });
    const pending = gate(
      { turnId: 't1', callId: 'c1', spec: appSpec, input: { name: 'Notes' }, trigger: 'text', tainted: false },
      { ...deps(db, core, events), signal: controller.signal },
    );
    await vi.waitFor(() => expect(calls).toEqual(['apps.resolve']));
    controller.abort();
    expect(await pending).toEqual({ verdict: 'refused' });
    expect(events).toEqual([]);
    expect(auditRows(db, 'tool.decision')[0]).toMatchObject({ outcome: 'refused' });
    db.close();
  });

  it('already_cancelled_turn_never_asks', async () => {
    const db = openDb();
    const events: AgentEventMessage[] = [];
    const controller = new AbortController();
    controller.abort();
    const r = await gate(
      { turnId: 't1', callId: 'c1', spec: spec('notes_write', 'local_write', true), input: {}, trigger: 'text', tainted: false },
      { ...deps(db, fakeCore(() => Promise.resolve({ ok: true })), events), signal: controller.signal },
    );
    expect(r).toEqual({ verdict: 'refused' });
    expect(events).toEqual([]);
    db.close();
  });

  it('denied_tool_is_denied_without_asking', async () => {
    const db = openDb();
    const events: AgentEventMessage[] = [];
    const d = { ...deps(db, fakeCore(() => Promise.resolve({ ok: true })), events), policy: basePolicy({ deniedTools: ['x'] }) };
    const r = await gate({ turnId: 't', callId: 'c', spec: spec('x', 'local_write', true), input: {}, trigger: 'text', tainted: false }, d);
    expect(r).toEqual({ verdict: 'denied' });
    expect(events).toEqual([]);
    expect(auditRows(db, 'tool.decision')[0]).toMatchObject({ decision: 'deny', reason: 'denied_tool' });
    db.close();
  });

  it('every_gate_writes_decision', async () => {
    const db = openDb();
    const events: AgentEventMessage[] = [];
    const core = fakeCore(() => Promise.resolve({ ok: true, token: 'tok' }));
    const d = deps(db, core, events);
    const base = { turnId: 't1', trigger: 'text' as const, tainted: false };
    expect(await gate({ ...base, callId: 'c1', spec: spec('time_now', 'read', false), input: {} }, d)).toEqual({
      verdict: 'run',
    });
    const refused = gate({ ...base, callId: 'c2', spec: spec('notes_write', 'local_write', true), input: {} }, d);
    const ev = events.find((e) => e.kind === 'confirm');
    if (ev?.kind !== 'confirm') throw new Error('confirm attendu');
    d.broker.answer(ev.requestId, false);
    expect(await refused).toEqual({ verdict: 'refused' });
    expect(await gate({ ...base, callId: 'c3', spec: trashSpec, input: { path: '/h/a.txt' } }, d)).toEqual({
      verdict: 'run',
      approval: 'tok',
    });
    const rows = auditRows(db, 'tool.decision');
    expect(rows.map((r) => [r.callId, r.decision, r.outcome])).toEqual([
      ['c1', 'allow', undefined],
      ['c2', 'confirm', 'refused'],
      ['c3', 'biometric', 'approved'],
    ]);
    expect(rows[0]).toMatchObject({ turnId: 't1', tool: 'time_now', risk: 'read', trigger: 'text', tainted: false, args: {} });
    expect(verifyAudit(db)).toEqual({ ok: true, brokenAt: null });
    db.close();
  });
});

describe('gate, actions protégées et applications', () => {
  function deps(db: Db, core: CoreClient, events: AgentEventMessage[] = [], policy = basePolicy()): GateDeps {
    return { db, policy, broker: new ConfirmBroker((e) => events.push(e)), core };
  }
  const clickTrash = spec('files_trash', 'local_write', true, {
    approval: (i) => ({ tool: 'system.trash', params: { path: i.path ?? '' } }),
  });

  it('click_on_protected_action_returns_core_token', async () => {
    const db = openDb();
    const events: AgentEventMessage[] = [];
    const d = deps(db, fakeCore(() => Promise.reject(new Error('non'))), events);
    const pending = gate(
      { turnId: 't1', callId: 'c1', spec: clickTrash, input: { path: '/h/a.txt' }, trigger: 'text', tainted: false },
      d,
    );
    const ev = events.find((e) => e.kind === 'confirm');
    if (ev?.kind !== 'confirm') throw new Error('confirm attendu');
    expect(ev.action).toEqual({ tool: 'system.trash', params: { path: '/h/a.txt' } });
    // La demande est journalisée avant d'être posée.
    expect(auditRows(db, 'tool.request')).toEqual([
      expect.objectContaining({ callId: 'c1', tool: 'files_trash', decision: 'confirm', args: { path: '/h/a.txt' } }),
    ]);
    expect(auditRows(db, 'tool.decision')).toEqual([]);
    d.broker.answer(ev.requestId, true, 'jeton-clic');
    expect(await pending).toEqual({ verdict: 'run', approval: 'jeton-clic' });
    expect(auditRows(db, 'tool.decision')[0]).toMatchObject({ decision: 'confirm', outcome: 'approved' });
    db.close();
  });

  it('protected_click_without_core_token_is_refused', async () => {
    const db = openDb();
    const events: AgentEventMessage[] = [];
    const d = deps(db, fakeCore(() => Promise.reject(new Error('non'))), events);
    const pending = gate(
      { turnId: 't1', callId: 'c1', spec: clickTrash, input: { path: '/h/a.txt' }, trigger: 'text', tainted: false },
      d,
    );
    const ev = events.find((e) => e.kind === 'confirm');
    if (ev?.kind !== 'confirm') throw new Error('confirm attendu');
    d.broker.answer(ev.requestId, true);
    expect(await pending).toEqual({ verdict: 'refused' });
    expect(auditRows(db, 'tool.decision')[0]).toMatchObject({ outcome: 'error' });
    db.close();
  });

  it('apps_are_resolved_before_decision', async () => {
    const db = openDb();
    const core = fakeCore(() => Promise.reject(new Error('non')));
    const d = deps(db, core, [], basePolicy({ deniedApps: ['com.apple.Terminal'] }));
    const apps = spec('apps_open', 'read', true, { targets: (i) => ({ apps: [i.name ?? ''] }) });
    const call = (callId: string, name: string) =>
      gate({ turnId: 't1', callId, spec: apps, input: { name }, trigger: 'text', tainted: false }, d);
    expect(await call('c1', 'Terminal')).toEqual({ verdict: 'denied' });
    expect(await call('c2', 'Inconnue')).toEqual({ verdict: 'denied' });
    expect(await call('c3', 'Notes')).toEqual({ verdict: 'run' });
    expect(core.calls.map(([m, p]) => [m, p])).toEqual([
      ['apps.resolve', { name: 'Terminal' }],
      ['apps.resolve', { name: 'Inconnue' }],
      ['apps.resolve', { name: 'Notes' }],
    ]);
    expect(auditRows(db, 'tool.decision').map((r) => r.reason)).toEqual(['denied_target', 'denied_target', undefined]);
    db.close();
  });
});

describe('Legba audit', () => {
  afterEach(() => clearKnownSecrets());

  it('audit_args_truncated_and_scrubbed', () => {
    const args = auditArgs({
      apiKey: 'sk-ant-abcdefghijklmnopqrstuvwxyz',
      nested: { password: 'p', accessToken: 't', ok: 1 },
      text: 'x'.repeat(5_000),
    }) as Record<string, unknown>;
    expect(args).not.toHaveProperty('apiKey');
    expect(args.nested).toEqual({ ok: 1 });
    // Recherche par racine (pluriels et mots collés compris), sauf quelques mots ordinaires.
    expect(
      auditArgs({
        tokens: 1,
        apikeys: 2,
        accesstoken: 3,
        refreshTokens: 4,
        clientSecret: 5,
        privateKey: 6,
        authorization: 7,
        cookie: 8,
        api_key: 9,
        PASSWORD: 10,
        passwd: 11,
        credentials: 12,
        sessionId: 13,
        bearer: 14,
        keyword: 15,
        keywords: 16,
        author: 17,
        authors: 18,
        keyboard: 19,
        monkey: 20,
        query: 21,
      }),
    ).toEqual({ keyword: 15, keywords: 16, author: 17, authors: 18, keyboard: 19, monkey: 20, query: 21 });
    expect(args.text).toHaveLength(200);
    expect(Buffer.byteLength(JSON.stringify(args))).toBeLessThanOrEqual(1_024);
  });

  it('audit_args_drop_pass_stem_keys', () => {
    expect(
      auditArgs({
        passphrase: 1,
        pass: 2,
        passcode: 3,
        mot_de_passe: 4,
        walletPassphrase: 5,
        passage: 6,
        passenger: 7,
        compass: 8,
        query: 9,
      }),
    ).toEqual({ passage: 6, passenger: 7, compass: 8, query: 9 });
  });

  it('audit_args_total_bounded_and_redacted', () => {
    registerSecret('mon-secret-perso-123');
    const args = auditArgs({
      a: 'é'.repeat(300),
      b: 'é'.repeat(300),
      c: 'é'.repeat(300),
      d: 'é'.repeat(300),
      note: 'clé mon-secret-perso-123 ici',
    });
    const json = JSON.stringify(args);
    expect(Buffer.byteLength(json)).toBeLessThanOrEqual(1_024);
    expect(json).not.toContain('mon-secret-perso-123');
    const small = auditArgs({ note: 'Bearer abcdefghijkl', list: ['mon-secret-perso-123'] });
    expect(small).toEqual({ note: '[secret]', list: ['[secret]'] });
  });

  it('audit_result_records_status_and_code_only', () => {
    const db = openDb();
    auditResult(db, { callId: 'c1', status: 'error', durationMs: 12, error: 'not_found' });
    expect(auditRows(db, 'tool.result')).toEqual([{ callId: 'c1', status: 'error', durationMs: 12, error: 'not_found' }]);
    db.close();
  });
});
