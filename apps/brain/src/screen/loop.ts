import type { JobRegistry } from '../daily/feed.js';
import { z } from 'zod';
import { ScreenErrorCode, type AgentEventMessage, type ScreenAction } from '@ifa/protocol';
import { AGENT_ERRORS_FR, AGENT_VOICE_ERRORS_FR, TOOL_REFUSALS_FR } from '../agent/prompts.fr.js';
import { keyRefOf, visionReady, type KeyRef, type ModelClients } from '../agent/router.js';
import type { Db } from '../db/open.js';
import type { ConfirmBroker } from '../legba/confirm.js';
import { gate, ownerAbsent, type GateResult, type StandingGrant } from '../legba/gate.js';
import type { LegbaPolicy } from '../legba/policy.js';
import {
  ScreenSessionState,
  admitObservation,
  openAppDecision,
  pauseOnSuspicious,
  scanScreenContent,
  screenGate,
  unattendedReadVerdict,
  type OwnerPresence,
  type ScreenObservation,
  type ScreenTrigger,
} from '../legba/screen.js';
import { reportSuspicious } from '../legba/suspicious.js';
import { TurnTaint, UNTRUSTED_RULES_FR } from '../legba/untrusted.js';
import { log } from '../log.js';
import { modelInfo, readCustomModels, resolveApiKey, type KeySource } from '../models/custom.js';
import { ModelError, type ChatMessage, type CompleteResult, type ModelClient, type ModelInfo, type ToolCall, type ToolDef } from '../models/types.js';
import { recordUsage } from '../models/usage.js';
import { readRolesConfig } from '../models/roles.js';
import { RemoteError } from '../rpc/server.js';
import { CATALOG, sourcesOfObservation, type CatalogApp, type Start } from '../tasks/catalog.js';
import { auditSent, standingApproval } from '../tasks/grants.js';
import { PLAYBOOKS_FR } from '../tasks/playbooks.fr.js';
import { screenLocalOnlySources, sensitiveApps, strictestSource, type PolicyOf } from '../tasks/policy.js';
import type { AutomationRun, CoreClient, SettingsReader, ToolSpec } from '../tools/types.js';
import { SCREEN_STEP_DEF, SCREEN_STEP_TOOL, intentRisk, screenStepSchema, type ScreenStep } from './actions.js';
import { perceive, type StepHeader } from './perceive.js';
import {
  IMAGE_REMOVED_FR,
  SCREEN_FR,
  SCREEN_JOB_LABEL_FR,
  SCREEN_LOOK_PROMPT_FR,
  SCREEN_RESULT_FR,
  SCREEN_STEP_SUMMARY_FR,
  screenActionSummaryFr,
  screenSystemPromptFr,
} from './prompts.fr.js';

export const SCREEN_TASK_TIMEOUT_MS = 300_000;
export const SCREEN_MODEL_TIMEOUT_MS = 45_000;
export const SCREEN_MAX_OUTPUT_TOKENS = 512;
export const DEFAULT_MAX_STEPS = 25;
export const MAX_UNCHANGED = 3;
/** Consecutive refusals by the core (Ifa's window, secure field, privacy) before giving up. */
const MAX_BLOCKED = 2;
/** Stale snapshots re-observed for free in a row; beyond, they count as steps. */
const FREE_STALE = 2;

const SYSTEM = screenSystemPromptFr(UNTRUSTED_RULES_FR);
const LOOK_SYSTEM = `${SCREEN_LOOK_PROMPT_FR}\n\n${UNTRUSTED_RULES_FR}`;

/** `screen.interrupted` notifications, routed to the task that owns the session. */
export class ScreenInterrupts {
  readonly #listeners = new Map<string, () => void>();

  watch(sessionId: string, listener: () => void): () => void {
    this.#listeners.set(sessionId, listener);
    return () => {
      if (this.#listeners.get(sessionId) === listener) this.#listeners.delete(sessionId);
    };
  }

  notify(sessionId: string): void {
    this.#listeners.get(sessionId)?.();
  }
}

export interface ScreenDeps {
  core: CoreClient;
  db: Db;
  broker: ConfirmBroker;
  emit: (ev: AgentEventMessage) => void;
  settings: SettingsReader;
  keys: KeySource;
  clients: Pick<ModelClients, 'get'>;
  interrupts: ScreenInterrupts;
  /** Registry tool names, searched in screen content. */
  toolNames: () => string[];
  policy: () => LegbaPolicy;
  /** `apps_open` of step 3 (denied apps included); `null` when the owner switched its module off. */
  appsOpen: ToolSpec<{ name: string }, unknown> | null;
  localOnlySources: () => string[];
  /** Owner's per-source choice: sensitive apps sent to the core, refused and local sources. */
  policyOf: PolicyOf;
  /** The panel's running jobs (step 6): a run no owner started shows a fixed label there. */
  jobs?: Pick<JobRegistry, 'start'>;
  /** Standing grants of the core (step 5), asked on a turn no owner started; absent: none. */
  standing?: StandingGrant;
  /** The owner's presence, for an unattended read-only read (`unattendedReadVerdict`); step 5 wires it. Absent: refused. */
  presence?: () => Promise<OwnerPresence | null>;
  now?: () => Date;
  modelTimeoutMs?: number;
}

export interface ScreenTask {
  turnId: string;
  goal: string;
  trigger: ScreenTrigger;
  signal: AbortSignal;
  /** The calling turn already holds local-only data: nothing goes to an online model. */
  localOnly?: boolean;
  /** Trusted start opened by the brain before the first observation (never by the model). */
  start?: Start;
  /** Bring the owner's front app back after a normal finish (`done`), never after an error or a stop. */
  restoreFront?: boolean;
  /** Conversation of the calling turn (given to the tools the task runs). */
  conversationId?: string;
  /** The automation run of a `schedule` turn: the core looks up its standing send grant at session start. */
  automation?: AutomationRun;
  /** The calling turn holds untrusted content: a standing grant never applies (sent to the core, which only restricts). */
  tainted?: boolean;
}

export type ScreenStatus = 'done' | 'failed' | 'interrupted' | 'step_limit' | 'unchanged' | 'timeout' | 'refused';

export interface ScreenTaskResult {
  status: ScreenStatus;
  summary: string;
  steps: number;
  costUsd: number | null;
  /** `no_vision_model`, `no_screen_permission`, `bad_key`…: why the task could not start. */
  error?: string;
  /** Precise source seen on screen (e.g. `whatsapp`), for the calling turn's routing. */
  sourceOverride?: string;
  /** Local-only content entered the task (the core's tag, a local source): the calling turn becomes local-only. */
  localOnly?: true;
}

function maxSteps(settings: SettingsReader): number {
  const v = settings.get('screen.max_steps');
  return typeof v === 'number' && Number.isInteger(v) ? Math.min(60, Math.max(5, v)) : DEFAULT_MAX_STEPS;
}

function taskCap(settings: SettingsReader): number | null {
  const v = settings.get('screen.task_cap_usd');
  return typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : null;
}

/** Key presence of the vision model, resolved once (the core is asked, never prompted). */
async function visionKeys(deps: Pick<ScreenDeps, 'settings' | 'keys'>): Promise<(ref: KeyRef) => boolean> {
  const choice = readRolesConfig(deps.settings).vision;
  const info = choice ? modelInfo(choice, readCustomModels(deps.settings)) : null;
  const ref = info ? keyRefOf(info) : null;
  if (!info || ref === null) return () => false;
  try {
    await resolveApiKey(info, deps.keys);
    return (r) => r === ref;
  } catch {
    return () => false;
  }
}

type Preflight = { ok: true; keyPresent: (ref: KeyRef) => boolean; taint: TurnTaint } | { ok: false; status: ScreenStatus; summary: string; error: string };

/** Before any capture: a usable vision model, then both permissions (read without a prompt). */
async function preflight(deps: ScreenDeps, localOnly: boolean): Promise<Preflight> {
  const keyPresent = await visionKeys(deps);
  const taint = TurnTaint.fromHistory([{ tainted: false, localOnly }], screenLocalOnlySources(deps.policyOf, deps.localOnlySources()));
  const ready = visionReady(deps.settings, keyPresent, { localOnly: taint.localOnly });
  if (!ready.ok) {
    if (ready.code === 'vision_online_only') return { ok: false, status: 'refused', summary: SCREEN_FR.local_only_refused, error: 'screen_refused' };
    if (ready.code === 'no_key') return { ok: false, status: 'failed', summary: AGENT_VOICE_ERRORS_FR.bad_key, error: 'bad_key' };
    return { ok: false, status: 'failed', summary: AGENT_ERRORS_FR.no_vision_model, error: 'no_vision_model' };
  }
  const perms = await deps.core.request('screen.permissions', {});
  if (perms.screenRecording !== 'granted' || perms.accessibility !== 'granted') {
    return { ok: false, status: 'failed', summary: SCREEN_RESULT_FR.no_permission, error: 'no_screen_permission' };
  }
  return { ok: true, keyPresent, taint };
}

/** Only the latest screenshot stays in the history; older ones become a placeholder. */
function dropOldImages(messages: ChatMessage[]): void {
  let lastUser = messages.length - 1;
  while (lastUser >= 0 && messages[lastUser]!.role !== 'user') lastUser--;
  messages.forEach((m, i) => {
    if (i === lastUser || m.role !== 'user' || typeof m.content === 'string') return;
    m.content = m.content.map((p) => (p.type === 'image' ? { type: 'text', text: IMAGE_REMOVED_FR } : p));
  });
}

/** One model call bounded by its own timeout and by the task's stop signal. */
async function callModel(
  client: ModelClient,
  req: { system: string; messages: ChatMessage[]; tools: ToolDef[] },
  stop: AbortSignal,
  timeoutMs: number,
): Promise<CompleteResult> {
  const signal = AbortSignal.any([stop, AbortSignal.timeout(timeoutMs)]);
  return client.complete({ ...req, messages: structuredClone(req.messages), signal, maxOutputTokens: SCREEN_MAX_OUTPUT_TOKENS });
}

/** Records a vision call and adds its cost; one unknown cost makes the total unknown. */
function recordVision(deps: ScreenDeps, turnId: string, info: ModelInfo, res: CompleteResult, total: number | null): number | null {
  try {
    const cost = recordUsage(deps.db, {
      ts: (deps.now ?? (() => new Date()))().getTime(),
      turnId,
      role: 'vision',
      provider: info.provider,
      model: info.model,
      ...(info.baseUrl ? { baseUrl: info.baseUrl } : {}),
      inputTokens: res.usage.inputTokens,
      outputTokens: res.usage.outputTokens,
    });
    return total === null || cost === null ? null : total + cost;
  } catch (e) {
    log.warn('consommation de la vision non enregistrée :', e instanceof Error ? e.name : 'erreur');
    return total;
  }
}

/** Catalog apps the observation may show (every candidate source). */
function catalogAppsOn(obs: ScreenObservation): CatalogApp[] {
  const sources = sourcesOfObservation(obs);
  return CATALOG.filter((a) => sources.includes(a.source));
}

/** Brain backstop of the core's account pages: Google account security and Gmail settings. */
function isAccountPage(url: string | null): boolean {
  if (!url || !URL.canParse(url)) return false;
  const u = new URL(url);
  const host = u.hostname.toLowerCase();
  return host === 'myaccount.google.com' || host.endsWith('.myaccount.google.com') || (host === 'mail.google.com' && u.hash.toLowerCase().startsWith('#settings'));
}

/** A bare catalog start page: the core opens it without a card. */
const isCatalogStart = (url: string) =>
  CATALOG.some((a) => {
    const start = a.start();
    return start.kind === 'url' && start.url === url;
  });

const BLOCKING = new Map<number, string>([
  [ScreenErrorCode.IfaWindow, 'ifa_window'],
  [ScreenErrorCode.SecureField, 'secure_field'],
  [ScreenErrorCode.Privacy, 'privacy'],
]);

/** What one step did: the output given back to the model, and its effect. */
type StepOutcome =
  | { kind: 'acted'; changed: boolean; summary: string }
  | { kind: 'error'; error: string; summary: string; blocking?: boolean; stale?: boolean }
  | { kind: 'end'; status: ScreenStatus; summary: string; error?: string };

/**
 * One screen task: observe → admit (taint, routing, suspicious content) → vision model →
 * classify → Legba → act, one action per step, until done, a limit, or an interruption. The
 * session always ends (`screen.session.end`).
 */
export async function runScreenTask(task: ScreenTask, deps: ScreenDeps): Promise<ScreenTaskResult> {
  // No owner started it: only while the owner is away from an unlocked Mac (the core checks it too).
  if (ownerAbsent(task.trigger) && unattendedReadVerdict((await deps.presence?.()) ?? null) !== 'run') {
    return { status: 'refused', summary: TOOL_REFUSALS_FR.owner_absent, steps: 0, costUsd: null, error: 'owner_absent' };
  }
  // A local-only catalog start (WhatsApp) needs a local vision model before the app opens.
  const startApp = task.start && CATALOG.find((a) => JSON.stringify(a.start()) === JSON.stringify(task.start));
  const startLocal = startApp !== undefined && screenLocalOnlySources(deps.policyOf, deps.localOnlySources()).includes(startApp.source);
  const pre = await preflight(deps, (task.localOnly ?? false) || startLocal);
  if (!pre.ok) return { status: pre.status, summary: pre.summary, steps: 0, costUsd: null, error: pre.error };
  const { keyPresent, taint } = pre;
  // Fixed label, never the goal nor screen text: the recap tells finished jobs as Ifa's own words.
  const job = ownerAbsent(task.trigger) ? (deps.jobs?.start('screen_task', SCREEN_JOB_LABEL_FR) ?? null) : null;
  const settings = deps.settings;
  const max = maxSteps(settings);
  const cap = taskCap(settings);

  const stop = new AbortController();
  let reason: 'interrupted' | 'timeout' | null = null;
  const halt = (r: 'interrupted' | 'timeout') => {
    reason ??= r;
    stop.abort(new DOMException(r, 'AbortError'));
  };
  if (task.signal.aborted) halt('interrupted');
  const onAbort = () => halt('interrupted');
  task.signal.addEventListener('abort', onAbort, { once: true });
  const deadline = setTimeout(() => halt('timeout'), SCREEN_TASK_TIMEOUT_MS);

  const emit = (ev: Omit<Extract<AgentEventMessage, { kind: 'screen' }>, 'turnId'>) => deps.emit({ ...ev, turnId: task.turnId });
  let sessionId: string | null = null;
  let unwatch = () => {};
  let steps = 0;
  let cost: number | null = 0;
  let override: string | undefined;
  let finished = false;
  // Standing grants of the core, asked on a turn no owner started (the session's own once it starts).
  let standing: StandingGrant | undefined = deps.standing;
  // The last send the core's grant approved: audited as sent once its `screen.act` returns.
  let granted: { token: string; ids: { automationId: string; runId: string; grantId: string } } | null = null;
  const result = (status: ScreenStatus, summary: string, extra: { error?: string } = {}): ScreenTaskResult => {
    finished = status === 'done';
    return {
      status,
      summary,
      steps,
      costUsd: cost,
      ...extra,
      ...(override ? { sourceOverride: override } : {}),
      ...(taint.localOnly ? { localOnly: true as const } : {}),
    };
  };
  const stopped = () => stop.signal.aborted;
  const stoppedResult = () => (reason === 'timeout' ? result('timeout', SCREEN_RESULT_FR.timeout) : result('interrupted', SCREEN_RESULT_FR.interrupted));

  try {
    if (stopped()) return stoppedResult();
    const automation = ownerAbsent(task.trigger) ? task.automation : undefined;
    const start = {
      turnId: task.turnId,
      apps: sensitiveApps(deps.policyOf),
      ...(task.restoreFront ? { restoreFront: true } : {}),
      ...(automation ? { automation } : {}),
    };
    const started = await deps.core.request('screen.session.start', start);
    sessionId = started.sessionId;
    const sid = sessionId;
    unwatch = deps.interrupts.watch(sid, () => halt('interrupted'));
    emit({ kind: 'screen', state: 'started' });

    // The core holds a send grant for this run: its sends are asked of the core, never of the owner.
    // `tainted`: the calling turn's (screen content always taints the task; the core tracks its own pauses).
    const standingGrant = automation !== undefined && started.standingGrant === true;
    if (automation && standingGrant) {
      standing = async (call) => {
        const r = await standingApproval({ core: deps.core, db: deps.db }, call, { ...automation, sessionId: sid, tainted: task.tainted ?? true });
        if (r !== 'none') granted = { token: r.approval, ids: { ...automation, grantId: r.grantId } };
        return r;
      };
    }
    const session = new ScreenSessionState(task.trigger, { standingGrant });
    if (task.start) {
      const ended = await openStart(task.start, sid, session);
      if (ended) return ended;
    }
    const messages: ChatMessage[] = [];
    let last: StepHeader['last'];
    let unchanged = 0;
    let blocked = 0;
    let stale = 0;

    for (;;) {
      if (stopped()) return stoppedResult();
      if (steps >= max) return result('step_limit', SCREEN_RESULT_FR.step_limit);

      let obs: ScreenObservation;
      try {
        obs = await deps.core.request('screen.observe', { sessionId: sid, image: true, ax: true });
      } catch (e) {
        if (stopped()) return stoppedResult();
        return coreEnd(e);
      }
      // The strictest source seen during the session, not the last one.
      override = strictestSource([...(override ? [override] : []), ...sourcesOfObservation(obs)], deps.policyOf);
      if (isAccountPage(obs.url)) return result('refused', SCREEN_RESULT_FR.refused);
      const vision = admitObservation(taint, obs, settings, keyPresent, deps.policyOf);
      if (!vision.ok) return result(vision.code === 'screen_refused' || vision.code === 'source_refused' ? 'refused' : 'failed', vision.message, { error: vision.code });
      const paused = await pauseOnSuspicious(obs, session, {
        db: deps.db,
        emit: deps.emit,
        broker: deps.broker,
        turnId: task.turnId,
        toolNames: deps.toolNames(),
        signal: stop.signal,
      });
      if (stopped()) return stoppedResult();
      if (paused === 'end') return result('refused', SCREEN_RESULT_FR.refused);
      if (paused === 'owner_absent') return result('refused', TOOL_REFUSALS_FR.owner_absent, { error: 'owner_absent' });

      const playbook = catalogAppsOn(obs)
        .map((a) => PLAYBOOKS_FR[a.id])
        .join('\n');
      const header: StepHeader = { goal: task.goal, step: steps + 1, maxSteps: max, ...(last ? { last } : {}), ...(playbook ? { playbook } : {}) };
      messages.push({ role: 'user', content: perceive(obs, header) });
      dropOldImages(messages);
      const info = modelInfo(vision.choice, readCustomModels(settings));
      if (!info) return result('failed', SCREEN_RESULT_FR.model_failed, { error: 'no_vision_model' });
      let res: CompleteResult;
      try {
        const client = await deps.clients.get(info);
        res = await callModel(client, { system: SYSTEM, messages, tools: [SCREEN_STEP_DEF] }, stop.signal, deps.modelTimeoutMs ?? SCREEN_MODEL_TIMEOUT_MS);
      } catch (e) {
        if (stopped()) return stoppedResult();
        return result('failed', SCREEN_RESULT_FR.model_failed, { error: e instanceof ModelError ? e.code : 'internal' });
      }
      steps++;
      cost = recordVision(deps, task.turnId, info, res, cost);
      if (stopped()) return stoppedResult();

      messages.push({ role: 'assistant', content: res.text, ...(res.toolCalls.length > 0 ? { toolCalls: res.toolCalls } : {}) });
      const [first, ...extra] = res.toolCalls;
      const answer = (call: ToolCall, output: unknown) =>
        messages.push({ role: 'tool', callId: call.id, name: call.name, content: JSON.stringify(output) });
      const parsed = first && first.name === SCREEN_STEP_TOOL && !first.invalid ? screenStepSchema.safeParse(first.args) : null;

      let outcome: StepOutcome;
      if (!first) outcome = { kind: 'error', error: 'no_action', summary: SCREEN_RESULT_FR.use_tool };
      else if (!parsed?.success) outcome = { kind: 'error', error: 'invalid_args', summary: SCREEN_RESULT_FR.use_tool };
      else outcome = await perform(parsed.data, obs, sid, session, first.id);

      if (outcome.kind === 'end') return result(outcome.status, outcome.summary, outcome.error ? { error: outcome.error } : {});
      if (first) answer(first, outcome.kind === 'acted' ? { changed: outcome.changed } : { error: outcome.error });
      for (const call of extra) answer(call, { error: 'one_action_per_step' });
      if (cap !== null && cost !== null && cost >= cap) return result('failed', SCREEN_RESULT_FR.cap);

      if (outcome.kind === 'acted') {
        blocked = 0;
        stale = 0;
        unchanged = outcome.changed ? 0 : unchanged + 1;
        last = { summary: outcome.summary, changed: outcome.changed };
        emit({ kind: 'screen', state: 'step', step: steps, summary: outcome.summary.slice(0, 400) });
        if (unchanged >= MAX_UNCHANGED) return result('unchanged', SCREEN_RESULT_FR.unchanged);
      } else {
        last = { summary: outcome.summary, changed: null, error: outcome.error };
        if (outcome.stale && ++stale <= FREE_STALE) steps--;
        if (outcome.blocking && ++blocked >= MAX_BLOCKED) return result('refused', SCREEN_RESULT_FR.refused);
      }
    }
  } finally {
    job?.end();
    clearTimeout(deadline);
    task.signal.removeEventListener('abort', onAbort);
    unwatch();
    if (sessionId !== null) {
      const restore = task.restoreFront && finished && !stopped();
      await deps.core.request('screen.session.end', { sessionId, ...(restore ? { restoreFront: true } : {}) }).catch(() => {});
      emit({ kind: 'screen', state: 'ended' });
    }
  }

  /**
   * Opens the trusted start before the first observation: a catalog start page at once, any other
   * address after the core's card (it shows the full address), an app through `apps_open` and Legba.
   * Returns the end of the task when the start is refused or fails.
   */
  async function openStart(start: Start, sid: string, session: ScreenSessionState): Promise<ScreenTaskResult | null> {
    const gateDeps = { db: deps.db, policy: deps.policy(), broker: deps.broker, core: deps.core, signal: stop.signal };
    const callId = 'screen_start';
    try {
      if (start.kind === 'url') {
        let approval: string | undefined;
        if (!isCatalogStart(start.url)) {
          const spec = openUrlSpec(start.url);
          const verdict = await gate({ turnId: task.turnId, callId, spec, input: {}, trigger: task.trigger, tainted: true }, gateDeps);
          if (stopped()) return stoppedResult();
          if (verdict.verdict !== 'run' || !verdict.approval) return result('refused', SCREEN_RESULT_FR.refused);
          approval = verdict.approval;
        }
        await deps.core.request('screen.open_url', { sessionId: sid, url: start.url, ...(approval ? { approval } : {}) });
      } else {
        // Like the model's open_app: a navigate step, with step 3's denied apps.
        // A switched-off « system » module opens no app.
        if (!deps.appsOpen) return result('refused', SCREEN_RESULT_FR.refused);
        const input = { name: start.name };
        const confirm = openAppDecision(session) === 'confirm';
        const verdict = await gate({ turnId: task.turnId, callId, spec: deps.appsOpen, input, trigger: task.trigger, tainted: confirm }, gateDeps);
        if (stopped()) return stoppedResult();
        if (verdict.verdict !== 'run') return result('refused', SCREEN_RESULT_FR.refused);
        session.markActed();
        await deps.appsOpen.run(input, {
          turnId: task.turnId,
          callId,
          signal: stop.signal,
          taint: { tainted: false, localOnly: task.localOnly ?? false },
          conversationId: task.conversationId ?? '',
        });
      }
      return null;
    } catch (e) {
      if (stopped()) return stoppedResult();
      return coreEnd(e);
    }
  }

  /** A core error that ends the task (observe failed, or interrupted/permission during an action). */
  function coreEnd(e: unknown): ScreenTaskResult {
    if (e instanceof RemoteError) {
      if (e.code === ScreenErrorCode.Interrupted) return result('interrupted', SCREEN_RESULT_FR.interrupted);
      if (e.code === ScreenErrorCode.PermissionMissing) return result('failed', SCREEN_RESULT_FR.no_permission, { error: 'no_screen_permission' });
      if (e.code === ScreenErrorCode.Privacy) return result('refused', SCREEN_RESULT_FR.refused);
    }
    return result('failed', SCREEN_RESULT_FR.refused, { error: 'core' });
  }

  /** Runs the step the model chose, under Legba; a core refusal is given back to the model. */
  async function perform(step: ScreenStep, obs: ScreenObservation, sid: string, session: ScreenSessionState, callId: string): Promise<StepOutcome> {
    const { action } = step;
    const gateDeps = { db: deps.db, policy: deps.policy(), broker: deps.broker, core: deps.core, signal: stop.signal, ...(standing ? { standing } : {}) };
    const refusedBy = (verdict: 'denied' | 'refused', summary: string): StepOutcome => ({ kind: 'error', error: verdict, summary });
    // No owner to ask (`owner_absent`): the session ends, the action waits for the owner.
    const absent = (v: GateResult): boolean => v.verdict === 'refused' && 'reason' in v;
    const waitOwner: StepOutcome = { kind: 'end', status: 'refused', summary: TOOL_REFUSALS_FR.owner_absent, error: 'owner_absent' };
    try {
      switch (action.kind) {
        case 'done':
          return { kind: 'end', status: 'done', summary: action.summary };
        case 'fail':
          return { kind: 'end', status: 'failed', summary: action.reason };
        case 'open_app': {
          const summary = SCREEN_STEP_SUMMARY_FR.open_app(action.name);
          if (!deps.appsOpen) return refusedBy('denied', summary);
          // An app is opened like a navigate step (screen table), with step 3's denied apps.
          const confirm = openAppDecision(session) === 'confirm';
          const input = { name: action.name };
          const verdict = await gate({ turnId: task.turnId, callId, spec: deps.appsOpen, input, trigger: task.trigger, tainted: confirm }, gateDeps);
          if (absent(verdict)) return waitOwner;
          if (verdict.verdict !== 'run') return refusedBy(verdict.verdict, summary);
          // A brain-side stop (turn cancel, deadline) may land while the card is open.
          if (stopped()) return { kind: 'end', ...stoppedResult() };
          session.markActed();
          await deps.appsOpen.run(input, {
            turnId: task.turnId,
            callId,
            signal: stop.signal,
            // The task acts on what the screen showed: untrusted content.
            taint: { tainted: true, localOnly: task.localOnly ?? false },
            conversationId: task.conversationId ?? '',
          });
          return { kind: 'acted', changed: true, summary };
        }
        case 'use_credential': {
          const summary = SCREEN_STEP_SUMMARY_FR.use_credential;
          const params = { snapshotId: obs.snapshotId, account: action.account, passwordElement: action.passwordElement };
          const spec = credentialSpec(params);
          const verdict = await gate({ turnId: task.turnId, callId, spec, input: {}, trigger: task.trigger, tainted: true }, gateDeps);
          if (absent(verdict)) return waitOwner;
          if (verdict.verdict !== 'run' || !verdict.approval) return refusedBy(verdict.verdict === 'denied' ? 'denied' : 'refused', summary);
          if (stopped()) return { kind: 'end', ...stoppedResult() };
          session.markActed();
          const { changed } = await deps.core.request('screen.fill_credential', {
            sessionId: sid,
            ...params,
            ...(action.usernameElement !== undefined ? { usernameElement: action.usernameElement } : {}),
            approval: verdict.approval,
          });
          return { kind: 'acted', changed, summary };
        }
        case 'ask_user_fill': {
          // Nobody to type a code: never asked on a turn no owner started.
          if (ownerAbsent(task.trigger)) return waitOwner;
          const { filled } = await deps.core.request('screen.fill_from_user', {
            sessionId: sid,
            snapshotId: obs.snapshotId,
            element: action.element,
            prompt: action.prompt,
          });
          return { kind: 'acted', changed: filled, summary: SCREEN_STEP_SUMMARY_FR.ask_user_fill };
        }
        default:
          return await screenAction(action, step, obs, sid, session, callId, gateDeps);
      }
    } catch (e) {
      if (stopped()) return { kind: 'end', ...stoppedResult() };
      if (e instanceof RemoteError) {
        if (e.code === ScreenErrorCode.StaleSnapshot) return { kind: 'error', error: 'stale', summary: 'Capture périmée', stale: true };
        const blocking = BLOCKING.get(e.code);
        if (blocking) return { kind: 'error', error: blocking, summary: blocking, blocking: true };
        if (e.code === ScreenErrorCode.ApprovalRequired) return { kind: 'error', error: 'approval_required', summary: 'Accord requis' };
        if (e.code === ScreenErrorCode.Interrupted || e.code === ScreenErrorCode.PermissionMissing) return { kind: 'end', ...coreEnd(e) };
      }
      return { kind: 'error', error: 'failed', summary: 'Échec de l’action' };
    }
  }

  async function screenAction(
    action: ScreenAction,
    step: ScreenStep,
    obs: ScreenObservation,
    sid: string,
    session: ScreenSessionState,
    callId: string,
    gateDeps: Parameters<typeof screenGate>[1],
  ): Promise<StepOutcome> {
    const classify = await deps.core.request('screen.classify', { sessionId: sid, snapshotId: obs.snapshotId, action });
    const summary = screenActionSummaryFr(action, null);
    const verdict = await screenGate(
      { turnId: task.turnId, callId, snapshotId: obs.snapshotId, action, classify, declared: intentRisk(step.intent), session },
      gateDeps,
    );
    if (verdict.verdict === 'refused' && 'reason' in verdict) {
      return { kind: 'end', status: 'refused', summary: TOOL_REFUSALS_FR.owner_absent, error: 'owner_absent' };
    }
    if (verdict.verdict !== 'run') return { kind: 'error', error: verdict.verdict, summary };
    if (stopped()) return { kind: 'end', ...stoppedResult() };
    const { changed } = await deps.core.request('screen.act', {
      sessionId: sid,
      snapshotId: obs.snapshotId,
      action,
      declaredRisk: verdict.approvedRisk,
      // Messaging apps: typing at a person's pace.
      ...(action.kind === 'type' && catalogAppsOn(obs).some((a) => a.humanPace) ? { pace: 'human' as const } : {}),
      ...(verdict.approval ? { approval: verdict.approval } : {}),
    });
    if (granted && verdict.approval === granted.token) {
      auditSent(deps.db, granted.ids);
      granted = null;
    }
    return { kind: 'acted', changed, summary };
  }
}

/** Ephemeral spec so an address off the catalog opens only after the core's card (token bound to the URL). */
function openUrlSpec(url: string): ToolSpec<object, never> {
  return {
    name: 'computer_use',
    description: 'Open an address',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: z.object({}),
    summarize: () => SCREEN_STEP_SUMMARY_FR.open_url,
    run: () => Promise.reject(new Error('gated only')),
    approval: () => ({ tool: 'screen.open_url', params: { url } }),
  };
}

/** Ephemeral spec so a stored login asks Touch ID through `gate` (bound to this exact fill). */
function credentialSpec(params: { snapshotId: string; account: string; passwordElement: number }): ToolSpec<object, never> {
  return {
    name: 'screen_credential',
    description: 'Stored login',
    risk: 'irreversible',
    sideEffects: true,
    output: 'trusted',
    input: z.object({}),
    summarize: () => SCREEN_STEP_SUMMARY_FR.credential_confirm,
    run: () => Promise.reject(new Error('gated only')),
    approval: () => ({ tool: 'screen.fill_credential', params }),
  };
}

export interface ScreenLookTask {
  turnId: string;
  question: string;
  signal: AbortSignal;
  localOnly?: boolean;
}

export type ScreenLookResult = { answer: string; sourceOverride?: string; localOnly?: true } | { error: string; message: string };

/** « Fa, regarde ça » : one observation, one vision call without tools, never an action. */
export async function screenLook(task: ScreenLookTask, deps: ScreenDeps): Promise<ScreenLookResult> {
  const pre = await preflight(deps, task.localOnly ?? false);
  if (!pre.ok) return { error: pre.error, message: pre.summary };
  const { sessionId } = await deps.core.request('screen.session.start', { turnId: task.turnId, apps: sensitiveApps(deps.policyOf) });
  const stop = new AbortController();
  const unwatch = deps.interrupts.watch(sessionId, () => stop.abort());
  const signal = AbortSignal.any([task.signal, stop.signal]);
  try {
    const obs = await deps.core.request('screen.observe', { sessionId, image: true, ax: true });
    const override = strictestSource(sourcesOfObservation(obs), deps.policyOf);
    if (isAccountPage(obs.url)) return { error: 'screen_refused', message: SCREEN_RESULT_FR.refused };
    const vision = admitObservation(pre.taint, obs, deps.settings, pre.keyPresent, deps.policyOf);
    if (!vision.ok) return { error: vision.code, message: vision.message };
    reportSuspicious(deps, { turnId: task.turnId, source: 'screen', patterns: scanScreenContent(obs, deps.toolNames()) });
    const info = modelInfo(vision.choice, readCustomModels(deps.settings));
    if (!info) return { error: 'no_vision_model', message: SCREEN_RESULT_FR.model_failed };
    const client = await deps.clients.get(info);
    const messages: ChatMessage[] = [{ role: 'user', content: perceive(obs, { goal: task.question, step: 1, maxSteps: 1 }) }];
    const res = await callModel(client, { system: LOOK_SYSTEM, messages, tools: [] }, signal, deps.modelTimeoutMs ?? SCREEN_MODEL_TIMEOUT_MS);
    recordVision(deps, task.turnId, info, res, 0);
    return { answer: res.text, ...(override ? { sourceOverride: override } : {}), ...(pre.taint.localOnly ? { localOnly: true as const } : {}) };
  } catch (e) {
    if (signal.aborted) return { error: 'interrupted', message: SCREEN_RESULT_FR.interrupted };
    if (e instanceof RemoteError && e.code === ScreenErrorCode.PermissionMissing) return { error: 'no_screen_permission', message: SCREEN_RESULT_FR.no_permission };
    if (e instanceof RemoteError && e.code === ScreenErrorCode.Privacy) return { error: 'screen_refused', message: SCREEN_RESULT_FR.refused };
    return { error: e instanceof ModelError ? e.code : 'failed', message: SCREEN_RESULT_FR.model_failed };
  } finally {
    unwatch();
    await deps.core.request('screen.session.end', { sessionId }).catch(() => {});
  }
}
