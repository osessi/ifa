import { z } from 'zod';
import type { AgentEventMessage, ScreenAction, ScreenRisk, Trigger, coreMethods } from '@ifa/protocol';
import { AGENT_ERRORS_FR, AGENT_VOICE_ERRORS_FR, TOOL_REFUSALS_FR } from '../agent/prompts.fr.js';
import { visionReady, type KeyRef } from '../agent/router.js';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import type { RoleChoice } from '../models/types.js';
import { SCREEN_FR, SCREEN_RESULT_FR, screenActionSummaryFr } from '../screen/prompts.fr.js';
import { sourcesOfObservation } from '../tasks/catalog.js';
import { strictestSource, type PolicyOf } from '../tasks/policy.js';
import type { Risk, SettingsReader, ToolSpec } from '../tools/types.js';
import type { ConfirmBroker } from './confirm.js';
import { gate, ownerAbsent, type GateDeps, type GateResult } from './gate.js';
import { sourcePolicy } from './sources.js';
import { detectSuspicious, reportSuspicious } from './suspicious.js';
import type { TurnTaint } from './untrusted.js';

export type ScreenObservation = z.infer<(typeof coreMethods)['screen.observe']['result']>;
export type ScreenClassify = z.infer<(typeof coreMethods)['screen.classify']['result']>;
/** `schedule` / `event`: no owner started the session, so nothing is ever asked (`owner_absent`). */
export type ScreenTrigger = Trigger;
export type ScreenDecision = 'allow' | 'confirm' | 'biometric' | 'refuse';

export const SCREEN_TOOL = 'screen_action';
/** Turns the owner started by asking in words: a screen session's first action needs no card (taps, hotkeys and events confirm it). */
export const USER_TRIGGERS: ReadonlySet<ScreenTrigger> = new Set(['text', 'voice', 'shortcut']);
const MAX_AUDIT_LABEL_CHARS = 80;
const MAX_SUMMARY_LABEL_CHARS = 200;
const RISK_ORDER: readonly ScreenRisk[] = ['navigate', 'input', 'consequential', 'financial'];
const cut = (s: string, max: number) => Array.from(s).slice(0, max).join('');

/** Higher of the core's risk and the intent the model declared: an intent never lowers it. */
const raise = (risk: ScreenRisk, declared?: ScreenRisk): ScreenRisk =>
  declared !== undefined && RISK_ORDER.indexOf(declared) > RISK_ORDER.indexOf(risk) ? declared : risk;

/**
 * State Legba keeps for one screen session: whether an action has run yet (the first action of a
 * session not started by the owner is confirmed), the suspicious patterns the owner accepted, and
 * whether the session is a model-free read (`readOnly`: navigate steps only).
 */
export class ScreenSessionState {
  #acted = false;
  readonly #approvedPatterns = new Set<string>();

  readonly readOnly: boolean;
  /** The core holds a standing send grant for this automation run (`screen.session.start`). */
  readonly standingGrant: boolean;

  constructor(
    readonly trigger: ScreenTrigger,
    opts: { readOnly?: boolean; standingGrant?: boolean } = {},
  ) {
    this.readOnly = opts.readOnly ?? false;
    this.standingGrant = opts.standingGrant ?? false;
  }

  get firstAction(): boolean {
    return !this.#acted;
  }

  markActed(): void {
    this.#acted = true;
  }

  /** Patterns not yet accepted by the owner in this session. */
  unapproved(patterns: readonly string[]): string[] {
    return patterns.filter((p) => !this.#approvedPatterns.has(p));
  }

  approve(patterns: readonly string[]): void {
    for (const p of patterns) this.#approvedPatterns.add(p);
  }
}

/**
 * Legba's table for one screen action (risk from the core, raised to the declared intent).
 * A session not started by the user confirms its first action; consequential always confirms;
 * financial always asks Touch ID. A read-only session runs navigate steps without a card whatever
 * the trigger (nothing untrusted decides its steps) and refuses anything else without asking.
 * An automation run whose grant the core holds (`standingGrant`) skips the first-action card for
 * navigate and input `screen.act` steps only (see `openAppDecision`): the core ends its session
 * on any action outside the grant's app.
 */
export function screenDecision(
  risk: ScreenRisk,
  ctx: { trigger: ScreenTrigger; firstAction: boolean; readOnly?: boolean; standingGrant?: boolean },
): ScreenDecision {
  if (ctx.readOnly) return risk === 'navigate' ? 'allow' : 'refuse';
  if (risk === 'financial') return 'biometric';
  if (risk === 'consequential') return 'confirm';
  return USER_TRIGGERS.has(ctx.trigger) || !ctx.firstAction || ctx.standingGrant === true ? 'allow' : 'confirm';
}

/**
 * Opening an app (the model's `open_app` or a run's start step): a navigate step under the
 * owner-absent rule. Owner ruling: a granted run may open its own app by itself; the core opens
 * only an app the grant's keys name, and ends the session on any other.
 */
export function openAppDecision(session: ScreenSessionState): ScreenDecision {
  return screenDecision('navigate', { trigger: session.trigger, firstAction: session.firstAction, readOnly: session.readOnly, standingGrant: session.standingGrant });
}

/** What the audit sees of a screen action: kind, risk, target label (80 chars), typed length only. */
function auditView(action: ScreenAction, risk: ScreenRisk, targetLabel: string | null) {
  return {
    action: action.kind,
    risk,
    target: targetLabel === null ? null : cut(targetLabel, MAX_AUDIT_LABEL_CHARS),
    ...(action.kind === 'type' ? { textLength: Array.from(action.text).length } : {}),
  };
}
type AuditView = ReturnType<typeof auditView>;

/** Legba risk that makes `decide()` return the screen decision (see `screenGate` for overrides). */
const GATE_RISK: Record<Exclude<ScreenDecision, 'refuse'>, Risk> = { allow: 'read', confirm: 'external', biometric: 'irreversible' };

/**
 * Ephemeral spec so a screen action goes through `gate` and its `tool.decision` audit. Its input
 * is the audit view (never the typed text); the protected action is the exact `screen.act` the
 * core will mint a token for, attached only when the core requires one.
 */
function screenSpec(
  snapshotId: string,
  action: ScreenAction,
  risk: ScreenRisk,
  targetLabel: string | null,
  decision: Exclude<ScreenDecision, 'refuse'>,
): ToolSpec<AuditView, never> {
  const protectedAction = risk === 'consequential' || risk === 'financial';
  return {
    name: SCREEN_TOOL,
    description: 'Screen action',
    risk: GATE_RISK[decision],
    // Not "no side effect": only so a tainted turn does not turn every allowed click into a confirm.
    sideEffects: decision !== 'allow',
    output: 'untrusted',
    source: 'screen',
    input: z.custom<AuditView>(),
    summarize: () => screenActionSummaryFr(action, targetLabel === null ? null : cut(targetLabel, MAX_SUMMARY_LABEL_CHARS)),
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
  /** Intent the model declared for this action; raises the core's risk, never lowers it. */
  declared?: ScreenRisk;
  session: ScreenSessionState;
}

/** `approvedRisk`: the risk the owner approved, to pass to `screen.act` as `declaredRisk` (never a default). */
export type ScreenGateResult =
  | Exclude<GateResult, { verdict: 'run' }>
  | (Extract<GateResult, { verdict: 'run' }> & { approvedRisk: ScreenRisk });

/**
 * Gate for one screen action (no owner: `owner_absent`, never a card, see `gate`). An `allow` override never relaxes a screen action (the table has
 * no override); a `confirm` override or a denied `screen_action` tool still apply. A read-only
 * session refuses anything but navigate here, without a card. Screen content
 * is always untrusted, so the request is always marked so.
 */
export async function screenGate(call: ScreenGateCall, deps: GateDeps): Promise<ScreenGateResult> {
  const risk = raise(call.classify.risk, call.declared);
  const decision = screenDecision(risk, {
    trigger: call.session.trigger,
    firstAction: call.session.firstAction,
    readOnly: call.session.readOnly,
    standingGrant: call.session.standingGrant,
  });
  // A read's target is a list row (or its list), whose label is message text: never audited.
  const label = call.session.readOnly ? null : call.classify.targetLabel;
  if (decision === 'refuse') {
    appendAudit(deps.db, {
      actor: 'legba',
      action: 'legba.screen_read_only_refused',
      payload: { turnId: call.turnId, callId: call.callId, ...auditView(call.action, risk, label) },
    });
    return { verdict: 'refused' };
  }
  const overrides = { ...deps.policy.overrides };
  if (overrides[SCREEN_TOOL] === 'allow') delete overrides[SCREEN_TOOL];
  const result = await gate(
    {
      turnId: call.turnId,
      callId: call.callId,
      spec: screenSpec(call.snapshotId, call.action, risk, label, decision),
      input: auditView(call.action, risk, label),
      trigger: call.session.trigger,
      tainted: true,
    },
    { ...deps, policy: { ...deps.policy, overrides } },
  );
  if (result.verdict !== 'run') return result;
  call.session.markActed();
  return { ...result, approvedRisk: risk };
}

/** Injection patterns in the window title, URL and the tree's labels and values. */
export function scanScreenContent(obs: ScreenObservation, toolNames: readonly string[] = []): string[] {
  const texts = [obs.windowTitle ?? '', obs.url ?? ''];
  for (const n of obs.ax ?? []) texts.push(n.label, n.value ?? '', ...(n.altLabels ?? []));
  return detectSuspicious(texts.join('\n'), toolNames);
}

/**
 * Suspicious content on screen: the session pauses (`screen paused`, `suspicious_content`
 * warning, audit) and asks the owner; refusal or timeout ends the session. The answer is audited;
 * patterns the owner accepted are not asked again in the same session. `toolNames`: the registry's.
 */
export async function pauseOnSuspicious(
  obs: ScreenObservation,
  session: ScreenSessionState,
  deps: {
    db: Db;
    emit: (ev: AgentEventMessage) => void;
    broker: ConfirmBroker;
    turnId: string;
    toolNames: readonly string[];
    signal?: AbortSignal;
  },
): Promise<'continue' | 'end' | 'owner_absent'> {
  const patterns = session.unapproved(scanScreenContent(obs, deps.toolNames));
  if (patterns.length === 0) return 'continue';
  deps.emit({ kind: 'screen', state: 'paused', turnId: deps.turnId });
  reportSuspicious(deps, { turnId: deps.turnId, source: 'screen', patterns });
  // No owner to ask (an automation, an event): no card, the session ends and waits for the owner.
  if (ownerAbsent(session.trigger)) {
    appendAudit(deps.db, {
      actor: 'legba',
      action: 'legba.screen_suspicious_answer',
      payload: { turnId: deps.turnId, patterns, outcome: 'owner_absent' },
    });
    return 'owner_absent';
  }
  const answer = await deps.broker.ask(
    { turnId: deps.turnId, tool: SCREEN_TOOL, summary: SCREEN_FR.suspicious_confirm, risk: 'external', untrusted: true },
    undefined,
    deps.signal,
  );
  appendAudit(deps.db, {
    actor: 'legba',
    action: 'legba.screen_suspicious_answer',
    payload: { turnId: deps.turnId, patterns, outcome: answer.outcome },
  });
  if (answer.outcome !== 'approved') return 'end';
  session.approve(patterns);
  return 'continue';
}

/** Precise source of what the screen shows: the strictest of every candidate (`sourcesOfObservation`). */
export function screenSourceOverride(obs: ScreenObservation, settings: SettingsReader): string | undefined {
  return strictestSource(sourcesOfObservation(obs), (s) => sourcePolicy(settings, s));
}

export type ScreenVision =
  | { ok: true; choice: RoleChoice }
  | { ok: false; code: 'screen_refused' | 'source_refused' | 'no_vision_model' | 'bad_key'; message: string };

/**
 * The one admission path for screen content, REQUIRED before every model request of the screen
 * loop (with an image or tree-only): a source the owner refused stops the session
 * (`source_refused`) before any model sees it (backstop: the core refuses it before capture);
 * otherwise the observation enters the turn as untrusted `screen` content plus every candidate
 * source (`sourcesOfObservation`), then the vision model is chosen; the strictest policy applies.
 * The core's `localOnly` tag (with or without a source) or any source whose policy is not `online` makes the turn local-only: it then goes only to an offline vision
 * model; otherwise the session stops with `screen_refused`, before any model request.
 */
export function admitObservation(
  taint: TurnTaint,
  obs: ScreenObservation,
  settings: SettingsReader,
  keyPresent: (ref: KeyRef) => boolean,
  policyOf: PolicyOf,
): ScreenVision {
  const sources = sourcesOfObservation(obs);
  const policies = sources.map(policyOf);
  // Refused: the session stops before the turn or any model sees the content.
  if (policies.includes('refuse')) return { ok: false, code: 'source_refused', message: TOOL_REFUSALS_FR.source_refused };
  taint.absorb({ output: 'untrusted', source: 'screen' });
  for (const source of sources) taint.absorb({ output: 'untrusted', source });
  if (obs.localOnly || policies.some((p) => p !== 'online')) taint.markLocalOnly();
  return screenVision(taint, settings, keyPresent);
}

function screenVision(taint: TurnTaint, settings: SettingsReader, keyPresent: (ref: KeyRef) => boolean): ScreenVision {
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

/** What the core reports of the owner for an unattended screen read (step 5 wires it). */
export interface OwnerPresence {
  /** Time since the owner last typed or moved the mouse. */
  idleMs: number;
  locked: boolean;
}

/** The owner typed or moved within this: an unattended read waits (it would fight the owner for the screen). */
export const UNATTENDED_READ_IDLE_MS = 60_000;

/**
 * Ruling: a read-only screen read may run in a turn no owner started, never while the Mac is locked, and deferred
 * while the owner has been active in the last 60 s. Unknown presence: refused. Interactive actions always wait.
 */
export function unattendedReadVerdict(presence: OwnerPresence | null): 'run' | 'defer' | 'refuse' {
  if (presence === null || presence.locked) return 'refuse';
  return presence.idleMs < UNATTENDED_READ_IDLE_MS ? 'defer' : 'run';
}
