import type { Db } from '../db/open.js';
import { RemoteError } from '../rpc/server.js';
import type { ApprovalAction, CoreClient, ToolSpec } from '../tools/types.js';
import { auditDecision, auditRequest, type DecisionOutcome } from './audit.js';
import type { ConfirmBroker } from './confirm.js';
import { decide, effectiveRisk, type LegbaPolicy } from './policy.js';

/** L'invite Touch ID peut rester ouverte 60 s côté cœur : le cerveau attend davantage. */
export const BIOMETRIC_TIMEOUT_MS = 75_000;

/** Codes du cœur : délai de la requête dépassé, biométrie non supportée. */
const REMOTE_TIMEOUT = -32000;
const PLATFORM_UNSUPPORTED = -32022;

export interface GateCall<I = unknown> {
  turnId: string;
  callId: string;
  spec: ToolSpec<I, unknown>;
  input: I;
  trigger: 'text' | 'voice' | 'shortcut';
  tainted: boolean;
}

export interface GateDeps {
  db: Db;
  policy: LegbaPolicy;
  broker: ConfirmBroker;
  core: CoreClient;
}

export type GateVerdict = 'run' | 'denied' | 'refused';

/**
 * `approval` : jeton du cœur, présent après une biométrie acceptée ; à passer à l'outil
 * (`ToolCtx.approval`) qui le joint à l'appel irréversible.
 */
export type GateResult = { verdict: 'run'; approval?: string } | { verdict: 'denied' } | { verdict: 'refused' };

/**
 * Décide, demande clic ou biométrie, puis écrit une ligne `tool.decision` (avec l'issue) au
 * journal d'audit, quel que soit le chemin.
 */
export async function gate<I>(call: GateCall<I>, deps: GateDeps): Promise<GateResult> {
  const { spec, input } = call;
  const risk = effectiveRisk(spec);
  const names = spec.targets?.(input).apps ?? [];
  // Sans application visée, aucune attente : la demande de confirmation part tout de suite.
  const apps = names.length > 0 ? await resolveApps(deps.core, names) : [];
  const decision = decide(spec, input, { tainted: call.tainted, apps }, deps.policy);
  const audit = (extra: { outcome?: DecisionOutcome; reason?: 'denied_tool' | 'denied_target' | 'no_approval_action' }) =>
    auditDecision(deps.db, {
      turnId: call.turnId,
      callId: call.callId,
      tool: spec.name,
      risk,
      decision: decision.kind,
      ...extra,
      trigger: call.trigger,
      tainted: call.tainted,
      input,
    });

  if (decision.kind === 'confirm' || decision.kind === 'biometric') {
    auditRequest(deps.db, {
      turnId: call.turnId,
      callId: call.callId,
      tool: spec.name,
      risk,
      decision: decision.kind,
      trigger: call.trigger,
      tainted: call.tainted,
      input,
    });
  }

  switch (decision.kind) {
    case 'allow':
      audit({});
      return { verdict: 'run' };
    case 'deny':
      audit({ reason: decision.reason });
      return { verdict: 'denied' };
    case 'confirm': {
      const action = spec.approval?.(input);
      const answer = await deps.broker.ask({
        turnId: call.turnId,
        tool: spec.name,
        summary: spec.summarize(input),
        risk,
        untrusted: call.tainted,
        ...(action ? { action } : {}),
      });
      if (answer.outcome !== 'approved') {
        audit({ outcome: answer.outcome });
        return { verdict: 'refused' };
      }
      if (!action) {
        audit({ outcome: 'approved' });
        return { verdict: 'run' };
      }
      // Action protégée : sans jeton du cœur, l'appel serait refusé par lui de toute façon.
      if (!answer.approval) {
        audit({ outcome: 'error' });
        return { verdict: 'refused' };
      }
      audit({ outcome: 'approved' });
      return { verdict: 'run', approval: answer.approval };
    }
    case 'biometric': {
      // Le texte de l'invite est rédigé par le cœur à partir de l'action structurée,
      // jamais à partir d'un texte venu du modèle.
      const action = spec.approval?.(input);
      if (!action) {
        audit({ outcome: 'refused', reason: 'no_approval_action' });
        return { verdict: 'refused' };
      }
      const { outcome, token } = await askBiometric(deps.core, action);
      audit({ outcome });
      return outcome === 'approved' && token ? { verdict: 'run', approval: token } : { verdict: 'refused' };
    }
  }
}

/** Identifiants de bundle des applications visées ; `undefined` si l'une n'est pas résolue. */
async function resolveApps(core: CoreClient, names: string[]): Promise<string[] | undefined> {
  try {
    const ids: string[] = [];
    for (const name of names) ids.push((await core.request('apps.resolve', { name })).bundleId);
    return ids;
  } catch {
    return undefined;
  }
}

async function askBiometric(
  core: CoreClient,
  action: ApprovalAction,
): Promise<{ outcome: DecisionOutcome; token?: string }> {
  try {
    const res = await core.request('auth.biometric', { action }, { timeoutMs: BIOMETRIC_TIMEOUT_MS });
    if (!res.ok || !res.token) return { outcome: 'refused' };
    return { outcome: 'approved', token: res.token };
  } catch (e) {
    if (e instanceof RemoteError && e.code === PLATFORM_UNSUPPORTED) return { outcome: 'unavailable' };
    if (e instanceof RemoteError && e.code === REMOTE_TIMEOUT) return { outcome: 'timeout' };
    return { outcome: 'error' };
  }
}
