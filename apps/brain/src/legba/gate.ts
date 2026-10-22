import type { Db } from '../db/open.js';
import { RemoteError } from '../rpc/server.js';
import type { Trigger } from '../agent/conversation.js';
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
  /** `schedule` (an automation) / `event`: turns and screen sessions not started by the owner. */
  trigger: Trigger;
  tainted: boolean;
  /** The owner's message of the turn (`text`, `voice`, `shortcut` only), for the tool's summary. */
  ownerText?: string;
  /** The call's summary as the loop built it (with the conversation); default `spec.summarize(input)`. */
  summary?: string;
}

/**
 * A send the owner pre-approved once for an automation (step 5): the core decides, never the brain, and its
 * single-use token goes with the action. `none` (the default) for anything else.
 */
export type StandingGrant = (call: GateCall) => Promise<{ approval: string } | 'none'>;

export interface GateDeps {
  db: Db;
  policy: LegbaPolicy;
  broker: ConfirmBroker;
  core: CoreClient;
  /**
   * Annulation du tour : la résolution des applications, la demande de clic et l'invite Touch ID
   * sont abandonnées tout de suite (refus). Une réponse tardive du cœur est ignorée ; un jeton émis sans être
   * utilisé expire de lui-même.
   */
  signal?: AbortSignal;
  /** Asked only on an automation's turn, for a decision that needs the owner. */
  standing?: StandingGrant;
}

const noStandingGrant: StandingGrant = async () => 'none';

/** Turns no owner started (an automation, an event): a confirmation becomes `owner_absent`, never a card. */
export const OWNER_ABSENT_TRIGGERS: ReadonlySet<Trigger> = new Set(['schedule', 'event']);
export const ownerAbsent = (trigger: Trigger): boolean => OWNER_ABSENT_TRIGGERS.has(trigger);

/** Tour annulé pendant une attente de Legba : la demande vaut refus. */
const isCancelled = (e: unknown, signal?: AbortSignal): boolean =>
  signal?.aborted === true || (e instanceof Error && e.name === 'AbortError');

/** Appel du cœur abandonné dès l'annulation du tour (la réponse tardive est ignorée). */
function untilAborted<T>(pending: Promise<T>, signal?: AbortSignal): Promise<T> {
  if (!signal) return pending;
  pending.catch(() => {});
  if (signal.aborted) return Promise.reject(new DOMException('tour annulé', 'AbortError'));
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(new DOMException('tour annulé', 'AbortError'));
    signal.addEventListener('abort', onAbort, { once: true });
    pending.then(resolve, reject).finally(() => signal.removeEventListener('abort', onAbort));
  });
}

export type GateVerdict = 'run' | 'denied' | 'refused';

/**
 * `approval` : jeton du cœur, présent après une biométrie acceptée ; à passer à l'outil
 * (`ToolCtx.approval`) qui le joint à l'appel irréversible.
 */
export type GateResult =
  | { verdict: 'run'; approval?: string }
  | { verdict: 'denied' }
  | { verdict: 'refused' }
  /** An automation's turn needed the owner: no card, no Touch ID, nothing approved; it waits for the owner. */
  | { verdict: 'refused'; reason: 'owner_absent' };

/**
 * Décide, demande clic ou biométrie, puis écrit une ligne `tool.decision` (avec l'issue) au
 * journal d'audit, quel que soit le chemin.
 */
export async function gate<I>(call: GateCall<I>, deps: GateDeps): Promise<GateResult> {
  const { spec, input } = call;
  const risk = effectiveRisk(spec);
  const names = spec.targets?.(input).apps ?? [];
  // Sans application visée, aucune attente : la demande de confirmation part tout de suite.
  const resolved = names.length > 0 ? await resolveApps(deps.core, names, deps.signal) : [];
  const cancelled = resolved === 'cancelled';
  const apps = cancelled ? undefined : resolved;
  const decision = decide(spec, input, { tainted: call.tainted, apps }, deps.policy);
  const audit = (extra: { outcome?: DecisionOutcome; reason?: 'denied_tool' | 'denied_target' | 'no_approval_action' | 'owner_absent'; via?: 'voice' }) =>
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
      redactArgs: spec.redactArgs === true,
    });

  // Tour annulé (pendant la résolution des applications ou avant) : refus, sans rien demander.
  if (cancelled || deps.signal?.aborted) {
    audit({ outcome: 'refused' });
    return { verdict: 'refused' };
  }

  // No owner started the turn (an automation, an event): nothing is asked, nothing is approved here; only the core
  // may hold a standing grant.
  if (ownerAbsent(call.trigger) && (decision.kind === 'confirm' || decision.kind === 'biometric')) {
    let standing: { approval: string } | 'none' = 'none';
    try {
      standing = await untilAborted((deps.standing ?? noStandingGrant)(call as GateCall), deps.signal);
    } catch {
      standing = 'none';
    }
    if (standing !== 'none' && !deps.signal?.aborted) {
      audit({ outcome: 'approved' });
      return { verdict: 'run', approval: standing.approval };
    }
    audit({ outcome: 'refused', reason: 'owner_absent' });
    return { verdict: 'refused', reason: 'owner_absent' };
  }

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
      redactArgs: spec.redactArgs === true,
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
      const action = spec.approval?.(input) ?? undefined;
      const answer = await deps.broker.ask(
        {
          turnId: call.turnId,
          tool: spec.name,
          summary: call.summary ?? spec.summarize(input, call.ownerText !== undefined ? { ownerText: call.ownerText } : {}),
          risk,
          untrusted: call.tainted,
          ...(action ? { action } : {}),
          ...(spec.clickOnly ? { clickOnly: true } : {}),
        },
        undefined,
        deps.signal,
      );
      // A spoken answer is audited as such (the core decided it, as for a click).
      const via = answer.via ? { via: answer.via } : {};
      if (answer.outcome !== 'approved') {
        audit({ outcome: answer.outcome, ...via });
        return { verdict: 'refused' };
      }
      if (!action) {
        audit({ outcome: 'approved', ...via });
        return { verdict: 'run' };
      }
      // Action protégée : sans jeton du cœur, l'appel serait refusé par lui de toute façon.
      if (!answer.approval) {
        audit({ outcome: 'error', ...via });
        return { verdict: 'refused' };
      }
      audit({ outcome: 'approved', ...via });
      return { verdict: 'run', approval: answer.approval };
    }
    case 'biometric': {
      // Le texte de l'invite est rédigé par le cœur à partir de l'action structurée,
      // jamais à partir d'un texte venu du modèle.
      const action = spec.approval?.(input) ?? undefined;
      if (!action) {
        audit({ outcome: 'refused', reason: 'no_approval_action' });
        return { verdict: 'refused' };
      }
      const { outcome, token } = await askBiometric(deps.core, action, deps.signal);
      audit({ outcome });
      return outcome === 'approved' && token ? { verdict: 'run', approval: token } : { verdict: 'refused' };
    }
  }
}

/**
 * Identifiants de bundle des applications visées ; `undefined` si l'une n'est pas résolue,
 * `cancelled` si le tour est annulé pendant la résolution.
 */
async function resolveApps(core: CoreClient, names: string[], signal?: AbortSignal): Promise<string[] | undefined | 'cancelled'> {
  try {
    const ids: string[] = [];
    for (const name of names) ids.push((await untilAborted(core.request('apps.resolve', { name }), signal)).bundleId);
    return ids;
  } catch (e) {
    return isCancelled(e, signal) ? 'cancelled' : undefined;
  }
}

async function askBiometric(
  core: CoreClient,
  action: ApprovalAction,
  signal?: AbortSignal,
): Promise<{ outcome: DecisionOutcome; token?: string }> {
  try {
    const res = await untilAborted(core.request('auth.biometric', { action }, { timeoutMs: BIOMETRIC_TIMEOUT_MS }), signal);
    // Annulé pendant que la réponse arrivait : jeton jamais utilisé.
    if (signal?.aborted) return { outcome: 'refused' };
    if (!res.ok || !res.token) return { outcome: 'refused' };
    return { outcome: 'approved', token: res.token };
  } catch (e) {
    if (isCancelled(e, signal)) return { outcome: 'refused' };
    if (e instanceof RemoteError && e.code === PLATFORM_UNSUPPORTED) return { outcome: 'unavailable' };
    if (e instanceof RemoteError && e.code === REMOTE_TIMEOUT) return { outcome: 'timeout' };
    return { outcome: 'error' };
  }
}
