import { z } from 'zod';
import type { AgentEventMessage, ScreenAction, ScreenRisk, coreMethods } from '@ifa/protocol';
import { AGENT_ERRORS_FR, AGENT_VOICE_ERRORS_FR } from '../agent/prompts.fr.js';
import { visionReady, type KeyRef } from '../agent/router.js';
import type { Db } from '../db/open.js';
import type { RoleChoice } from '../models/types.js';
import { SCREEN_FR, screenActionSummaryFr } from '../screen/prompts.fr.js';
import type { Risk, SettingsReader, ToolSpec } from '../tools/types.js';
import type { ConfirmBroker } from './confirm.js';
import { gate, type GateDeps, type GateResult } from './gate.js';
import { detectSuspicious, reportSuspicious } from './suspicious.js';
import type { TurnTaint } from './untrusted.js';

export type ScreenObservation = z.infer<(typeof coreMethods)['screen.observe']['result']>;
export type ScreenClassify = z.infer<(typeof coreMethods)['screen.classify']['result']>;
export type ScreenTrigger = 'text' | 'voice' | 'shortcut' | 'schedule' | 'event';
export type ScreenDecision = 'allow' | 'confirm' | 'biometric';

export const SCREEN_TOOL = 'screen_action';
const USER_TRIGGERS: ReadonlySet<ScreenTrigger> = new Set(['text', 'voice', 'shortcut']);
const MAX_AUDIT_LABEL_CHARS = 80;

/**
 * Legba's table for one screen action (risk from the core, raised to the declared intent).
 * A session not started by the user confirms its first action; consequential always confirms;
 * financial always asks Touch ID.
 */
export function screenDecision(risk: ScreenRisk, ctx: { trigger: ScreenTrigger; firstAction: boolean }): ScreenDecision {
  if (risk === 'financial') return 'biometric';
  if (risk === 'consequential') return 'confirm';
  return USER_TRIGGERS.has(ctx.trigger) || !ctx.firstAction ? 'allow' : 'confirm';
}

/** What the audit sees of a screen action: kind, risk, target label (80 chars), typed length only. */
function auditView(action: ScreenAction, classify: ScreenClassify) {
  return {
    action: action.kind,
    risk: classify.risk,
    target: classify.targetLabel === null ? null : Array.from(classify.targetLabel).slice(0, MAX_AUDIT_LABEL_CHARS).join(''),
    ...(action.kind === 'type' ? { textLength: Array.from(action.text).length } : {}),
  };
}
type AuditView = ReturnType<typeof auditView>;

/** Legba risk that makes `decide()` return the screen decision (see `screenGate` for overrides). */
const GATE_RISK: Record<ScreenDecision, Risk> = { allow: 'read', confirm: 'external', biometric: 'irreversible' };

/**
 * Ephemeral spec so a screen action goes through `gate` and its `tool.decision` audit. Its input
 * is the audit view (never the typed text); the protected action is the exact `screen.act` the
 * core will mint a token for, attached only when the core requires one.
 */
export function screenSpec(snapshotId: string, action: ScreenAction, classify: ScreenClassify, decision: ScreenDecision): ToolSpec<AuditView, never> {
  const protectedAction = classify.risk === 'consequential' || classify.risk === 'financial';
  return {
    name: SCREEN_TOOL,
    description: 'Screen action',
    risk: GATE_RISK[decision],
    // Not "no side effect": only so a tainted turn does not turn every allowed click into a confirm.
    sideEffects: decision !== 'allow',
    output: 'untrusted',
    source: 'screen',
    input: z.custom<AuditView>(),
    summarize: () => screenActionSummaryFr(action, classify.targetLabel),
    run: () => Promise.reject(new Error('screen_action is gated only, never run')),
    ...(protectedAction ? { approval: () => ({ tool: 'screen.act', params: { snapshotId, action } }) } : {}),
  };
}

export interface ScreenGateCall {
  turnId: string;
  callId: string;
  snapshotId: string;
  action: ScreenAction;
  classify: ScreenClassify;
  trigger: ScreenTrigger;
  firstAction: boolean;
  tainted: boolean;
}

/** `declaredRisk`: the risk the owner approved, to pass to `screen.act` (never a default). */
export type ScreenGateResult = Exclude<GateResult, { verdict: 'run' }> | (Extract<GateResult, { verdict: 'run' }> & { declaredRisk: ScreenRisk });

/**
 * Gate for one screen action. An `allow` override never relaxes a screen action (the table has
 * no override); a `confirm` override or a denied `screen_action` tool still apply.
 */
export async function screenGate(call: ScreenGateCall, deps: GateDeps): Promise<ScreenGateResult> {
  const decision = screenDecision(call.classify.risk, call);
  const overrides = { ...deps.policy.overrides };
  if (overrides[SCREEN_TOOL] === 'allow') delete overrides[SCREEN_TOOL];
  const result = await gate(
    {
      turnId: call.turnId,
      callId: call.callId,
      spec: screenSpec(call.snapshotId, call.action, call.classify, decision),
      input: auditView(call.action, call.classify),
      trigger: call.trigger,
      tainted: call.tainted,
    },
    { ...deps, policy: { ...deps.policy, overrides } },
  );
  return result.verdict === 'run' ? { ...result, declaredRisk: call.classify.risk } : result;
}

/** Injection patterns in the window title and the tree's labels and values. */
export function scanScreenContent(obs: ScreenObservation, toolNames: readonly string[] = []): string[] {
  const texts = [obs.windowTitle ?? ''];
  for (const n of obs.ax ?? []) texts.push(n.label, n.value ?? '', ...(n.altLabels ?? []));
  return detectSuspicious(texts.join('\n'), toolNames);
}

/**
 * Suspicious content on screen: the session pauses (`screen paused`, `suspicious_content`
 * warning, audit) and asks the owner; refusal or timeout ends the session.
 */
export async function pauseOnSuspicious(
  obs: ScreenObservation,
  deps: { db: Db; emit: (ev: AgentEventMessage) => void; broker: ConfirmBroker; turnId: string; toolNames?: readonly string[]; signal?: AbortSignal },
): Promise<'continue' | 'end'> {
  const patterns = scanScreenContent(obs, deps.toolNames);
  if (patterns.length === 0) return 'continue';
  deps.emit({ kind: 'screen', state: 'paused', turnId: deps.turnId });
  reportSuspicious(deps, { turnId: deps.turnId, source: 'screen', patterns });
  const answer = await deps.broker.ask(
    { turnId: deps.turnId, tool: SCREEN_TOOL, summary: SCREEN_FR.suspicious_confirm, risk: 'external', untrusted: true },
    undefined,
    deps.signal,
  );
  return answer.outcome === 'approved' ? 'continue' : 'end';
}

const WHATSAPP_HOST = 'web.whatsapp.com';

function hostOf(url: string | null): string | null {
  if (!url) return null;
  try {
    return new URL(url).hostname.toLowerCase();
  } catch {
    return null;
  }
}

/**
 * Precise source of what the screen shows, beyond `screen`. Title match fails toward local:
 * a window merely named WhatsApp is routed as WhatsApp.
 * shortcut: fixed WhatsApp rule; replace with `sourceForApp` + the `refuse` policy when step 6 merges.
 */
export function screenSourceOverride(obs: ScreenObservation): 'whatsapp' | undefined {
  if (obs.app.bundleId === 'net.whatsapp.WhatsApp') return 'whatsapp';
  if (hostOf(obs.url) === WHATSAPP_HOST) return 'whatsapp';
  const title = (obs.windowTitle ?? '').toLowerCase();
  return title.includes(WHATSAPP_HOST) || /\bwhatsapp\b/.test(title) ? 'whatsapp' : undefined;
}

/** Every observation enters the turn as untrusted `screen` content, plus its precise source. */
export function absorbObservation(taint: TurnTaint, obs: ScreenObservation): void {
  taint.absorb({ output: 'untrusted', source: 'screen' }, screenSourceOverride(obs));
}

export type ScreenVision =
  | { ok: true; choice: RoleChoice }
  | { ok: false; code: 'screen_refused' | 'no_vision_model' | 'bad_key'; message: string };

/**
 * Vision model for the next screen image: a local-only turn sends it only to an offline vision
 * model, otherwise the session stops with `screen_refused` (before any model request).
 */
export function screenVision(taint: TurnTaint, settings: SettingsReader, keyPresent: (ref: KeyRef) => boolean): ScreenVision {
  const ready = visionReady(settings, keyPresent, { localOnly: taint.localOnly });
  if (ready.ok) return ready;
  switch (ready.code) {
    case 'vision_online_only':
      return { ok: false, code: 'screen_refused', message: SCREEN_FR.local_only_refused };
    case 'no_key':
      return { ok: false, code: 'bad_key', message: AGENT_VOICE_ERRORS_FR.bad_key };
    default:
      return { ok: false, code: 'no_vision_model', message: AGENT_ERRORS_FR.no_vision_model };
  }
}
