import type { Db } from '../db/open.js';
import { RemoteError } from '../rpc/server.js';
import type { ApprovalAction, CoreClient, ToolSpec } from '../tools/types.js';
import { auditDecision, type DecisionOutcome } from './audit.js';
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
  const decision = decide(spec, input, { tainted: call.tainted }, deps.policy);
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

  switch (decision.kind) {
    case 'allow':
      audit({});
      return { verdict: 'run' };
    case 'deny':
      audit({ reason: decision.reason });
      return { verdict: 'denied' };
    case 'confirm': {
      const outcome = await deps.broker.ask({
        turnId: call.turnId,
        tool: spec.name,
        summary: spec.summarize(input),
        risk,
        untrusted: call.tainted,
      });
      audit({ outcome });
      return outcome === 'approved' ? { verdict: 'run' } : { verdict: 'refused' };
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
