import type { z } from 'zod';
import type { Recap, Risk, Trigger } from '@ifa/protocol';
import type { TriageModel } from '../daily/models.js';
import type { MuteRule } from '../daily/recap/triage.js';
import type { ReminderAction, ReminderRow } from '../daily/reminders.js';
import type { AutomationSchedule, AutomationRunStatus, EventCondition } from '@ifa/protocol';
import type { AutomationRow, TaskRow } from '../daily/repo.js';
import type { Db } from '../db/open.js';
import type { TaintFlags } from '../legba/untrusted.js';
import type { Embedder } from '../memory/embedding/embedder.js';
import type { VectorIndex } from '../memory/vectors.js';
import type { RpcServer } from '../rpc/server.js';
import type { SendGrantApp } from '../tasks/grants.js';

export type { Risk };

/** Appels du cerveau vers le cœur (`RpcServer.request`, typé sur `coreMethods`). */
export type CoreClient = Pick<RpcServer, 'request'>;

/** Contexte d'exécution d'un outil autorisé par Legba. */
export interface ToolCtx {
  turnId: string;
  callId: string;
  signal: AbortSignal;
  /**
   * Jeton émis par le cœur (clic ou biométrie) pour l'action d'`approval(input)` ; à joindre à
   * l'appel protégé du cœur, qui refuse sans lui.
   */
  approval?: string;
  /**
   * The turn holds content not cleared for speech (`TurnTaint.speechUnsafe`: tainted, unless every untrusted source was
   * speech-safe — weather, numbers mapped to Ifa's own labels). Text the tool stores is then never read aloud.
   */
  speechUnsafe?: boolean;
  /** The turn's flags when the tool starts (snapshot); `taint.localOnly`: nothing may go to an online model. */
  taint: TaintFlags;
  conversationId: string;
  /** Trigger of the turn (`schedule` / `event`: no owner; screen sessions they open never ask). */
  trigger?: Trigger;
  /** The owner's own message of the turn, verbatim; set by the loop for `text`, `voice` and `shortcut` turns only. */
  ownerText?: string;
  /** The automation run of a `schedule` turn (its standing send grant is asked for by id, never trusted from here). */
  automation?: AutomationRun;
}

/** An automation's run, as `screen.session.start` names it to the core. */
export interface AutomationRun {
  automationId: string;
  runId: string;
}

/** Action du cœur décrite de façon structurée : le cœur en rédige lui-même l'invite. */
export interface ApprovalAction {
  tool: string;
  params: Record<string, unknown>;
}

export interface ToolSpec<I = unknown, O = unknown> {
  /** `^[a-z][a-z0-9_]{0,63}$` (contrainte des fournisseurs). */
  name: string;
  description: string;
  risk: Risk;
  sideEffects: boolean;
  /** Vrai si l'outil ouvre un fichier avec une application (peut lancer du code) : au moins `external`. */
  opensFiles?: boolean;
  output: 'trusted' | 'untrusted';
  source?: string;
  /**
   * Vrai si l'outil envoie ses arguments hors de la machine (réseau) : refusé dès que le tour
   * contient une donnée réservée au local, qui pourrait sortir par ces arguments.
   */
  egress?: boolean;
  input: z.ZodType<I>;
  /** Module the tool belongs to (a built-in module id, or an installed module's slug). */
  module?: string;
  /** Input schema sent to providers instead of `input`'s (a module tool's pinned schema); an object schema. */
  jsonSchema?: Record<string, unknown>;
  /**
   * The turn's taint from this output, replacing `output === 'untrusted'` (wrapping still follows `output`):
   * for a tool whose output is only sometimes untrusted or local-only (recalled memories).
   */
  flags?(output: O): Partial<TaintFlags>;
  /** Arguments are content (memories): audited as `{ redacted: true, length }` only, never as given. */
  redactArgs?: true;
  /** Défaut 15 000 ms. */
  timeoutMs?: number;
  /**
   * Fixes what the call acts on once, before the summary and the gate: `run` gets the same input, so the owner
   * approves exactly what runs (« oublie ça » while a new capture lands).
   */
  resolve?(input: I, ctx: { conversationId: string }): I;
  /** Français, pour la bulle. `ownerText`: the turn's own words, when the owner typed or said them. */
  summarize(input: I, ctx?: { conversationId?: string; ownerText?: string }): string;
  /** Its confirm card is approved by a click only, never by voice (the core keeps the flag). */
  clickOnly?: true;
  /** Fixed label for the turn's tool log (memory) when `summarize` carries model-written text. */
  logLabel?: string;
  /**
   * A refusal decided before Legba's gate (from the arguments and the turn), so the owner is never asked to approve a
   * call that would be refused.
   */
  precheck?(input: I, ctx: { turnId: string; taint: TaintFlags }): ToolError | null;
  run(input: I, ctx: ToolCtx): Promise<O>;
  undo?(output: O, ctx: ToolCtx): Promise<void>;
  targets?(input: I): { apps?: string[]; paths?: string[] };
  /**
   * Action protégée du cœur (corbeille, déplacement…) : obligatoire pour tout outil qui en
   * appelle une, et pour tout outil `irreversible`. Le cœur la décrit lui-même et émet le jeton
   * (clic ou biométrie) ; un tel outil n'est jamais exécuté sans demander. `null`: no protected
   * action for this input (a module tool whose arguments fit the card).
   */
  approval?(input: I): ApprovalAction | null;
}

export const DEFAULT_TOOL_TIMEOUT_MS = 15_000;

/** Lecture des réglages (`null` : réglage absent). */
export interface SettingsReader {
  get(key: string): unknown;
}

/** Dépendances injectées des outils : rien n'atteint l'OS ni le réseau sans elles. */
export interface ToolDeps {
  core: CoreClient;
  fetch: typeof fetch;
  settings: SettingsReader;
  now: () => Date;
  /** Fuseau de l'utilisateur ; défaut : celui du système. */
  timeZone?: string;
  /** Dossier personnel pour développer `~` des chemins interdits ; défaut `os.homedir()`. */
  home?: string;
  /** Reminders and tasks (`DailyService`); absent, their tools answer `unavailable`. */
  daily?: DailyApi;
  /** Automations (`DailyService`); absent, their tools answer `unavailable`. */
  automations?: AutomationApi;
  /** Memory (the memory service); absent → no memory tools. */
  memory?: ToolMemory;
  /** Models and the orb's chip for dropped files; absent: no summary (`no_model`), no chip. */
  files?: DroppedFilesApi;
}

/** What the dropped-file tools reach besides memory. */
export interface DroppedFilesApi {
  /** A model for a tool-less summary (local-only content: an offline one, else none), as the recap triage picks. */
  pick(o: { localOnly: boolean }): Promise<TriageModel | null>;
  /** Shows a short plain text under the orb (`orb.chip`). */
  chip(text: string): void;
}

/** What the memory tools reach: the database, the vector index and the background worker. */
export interface ToolMemory {
  db: Db;
  index: VectorIndex | null;
  /** The embedder of the moment (it can change or go away); `null`: words only. */
  embedder(): Embedder | null;
  /** Tells the background worker (Zangbeto) there is new work; `forget` / `restore` also refresh the memory windows. */
  kick(reason: 'episode' | 'forget' | 'restore'): void;
}

/** Automations as the agent tools use them (implemented by `DailyService`). Audited with ids only. */
export interface AutomationApi {
  /** Exactly one of `schedule` and `on`. Throws RangeError on an invalid schedule, `TooManyAutomationsError` past the cap. */
  createAutomation(a: {
    title: string;
    instruction: string;
    schedule: AutomationSchedule | null;
    on?: EventCondition | null;
    turnId: string | null;
    /** Pre-generated when a send grant was created for it first. */
    id?: string;
    /** Display only (the grant lives in the core). */
    sends?: { app: string; recipient: string };
  }): AutomationRow;
  /** The core's send grant for `automationId` (its card, then Touch ID); asked before the automation is stored. */
  grantSend(o: { automationId: string; app: SendGrantApp; recipient: string; text: string; minGapMs: number }): Promise<{ grantId: string } | { error: 'refused' | 'invalid' }>;
  /** The core's answer for a folder a new `file_added` automation would watch; null: no answer. Never a prompt. */
  checkFolder(folder: string): Promise<{ path: string; ok: boolean; reason?: string } | null>;
  /** Whether a « before a calendar event » condition can work now (a calendar chosen, allowed and readable). */
  calendarAvailable(): Promise<boolean>;
  /** Not deleted, oldest first. */
  listAutomations(): AutomationRow[];
  lastRun(id: string): { at: number; status: AutomationRunStatus } | null;
  /** Pause or resume; false if unknown. */
  setAutomationState(id: string, state: AutomationRow['state'], by: 'user' | 'agent'): boolean;
  /** Soft delete; its pending runs are dropped. */
  removeAutomation(id: string, by: 'user' | 'agent'): boolean;
  /** Undoes `removeAutomation` (a send grant is never restored); `TooManyAutomationsError` past the cap. */
  restoreAutomation(id: string, by: 'user' | 'agent'): boolean;
}

/** Reminders and tasks as the agent tools use them (implemented by `DailyService`). */
export interface DailyApi {
  /** Defaults (prealert, channel) come from the settings; throws RangeError on an invalid recurrence. */
  createReminder(r: {
    title: string;
    at: number;
    prealertMin?: number;
    channel?: ReminderRow['channel'];
    recurrence?: ReminderRow['recurrence'];
    createdBy: 'user' | 'agent';
    speechUnsafe: boolean;
    turnId: string | null;
    taskId?: string | null;
  }): ReminderRow;
  /** null if the reminder is unknown or already finished. */
  actOnReminder(id: string, action: ReminderAction, by: 'user' | 'agent'): ReminderRow | null;
  /**
   * Undo: writes `before` back only if the row was not written since `expectedUpdatedAt` (`repo.restoreReminder`),
   * then reconciles the scheduler; false if it changed (a newer ring) or is unknown. Throws `TooManyRemindersError`
   * when it would bring a finished reminder back past the cap.
   */
  restoreReminder(before: ReminderRow, expectedUpdatedAt: number, by: 'user' | 'agent'): boolean;
  /** Reminders still to ring, as the `MAX_ACTIVE_REMINDERS` cap counts them (missed history rows excluded). */
  activeReminderCount(): number;
  /** The active reminder linked to a task (`repo.activeReminderForTask`). */
  reminderForTask(taskId: string): ReminderRow | null;
  listReminders(status: 'active' | 'done' | 'all', limit: number): ReminderRow[];
  ringing(): ReminderRow[];
  addTask(t: { title: string; notes?: string | null; dueAt?: number | null; createdBy: 'user' | 'agent'; speechUnsafe: boolean }): TaskRow;
  /** `speechUnsafe`: set when the acting turn writes text (title, notes); sticky once set (`repo.updateTask`). */
  updateTask(
    id: string,
    patch: { title?: string; notes?: string | null; dueAt?: number | null; status?: 'open' | 'done'; speechUnsafe?: boolean },
    by: 'user' | 'agent',
  ): boolean;
  listTasks(status: 'open' | 'done' | 'all', limit: number): TaskRow[];
  /** Soft delete. */
  removeTask(id: string, by: 'user' | 'agent'): boolean;
  /** Undoes `removeTask`, back to the status the task had. */
  restoreTask(id: string, status: 'open' | 'done', by: 'user' | 'agent'): boolean;
  /** A stored recap; no id: the latest. */
  recap(id?: string): Recap | null;
  /** Runs a recap now (or joins the running one); stored and delivered (card, template speech). */
  runRecap(reason: 'session' | 'manual'): Promise<Recap>;
  /** « Ne m’en parle plus » (`recap_mute`, `recap.feedback`): a mute rule; returns its id. */
  addMuteRule(rule: MuteRule, by: 'user' | 'agent'): number;
  /** Undo of `addMuteRule`. */
  deleteRule(id: number, by: 'user' | 'agent'): boolean;
}

/**
 * Own key of an output that carries stored text an earlier tainted turn wrote (a row with `speechUnsafe`): the loop
 * renders and absorbs that output as untrusted, source `ifa`. The owner's own items stay trusted and speakable.
 */
export const UNTRUSTED_OUTPUT: unique symbol = Symbol('untrustedOutput');

/** Erreur d'outil rendue au modèle telle quelle : `{error: code, message}` (français court). */
export class ToolError extends Error {
  /** The message comes from outside Ifa (a module's error text): wrapped, scanned and tainting like an untrusted output. */
  readonly untrusted: boolean;
  constructor(
    readonly code: string,
    message: string,
    o: { untrusted?: boolean } = {},
  ) {
    super(message);
    this.name = 'ToolError';
    this.untrusted = o.untrusted === true;
  }
}
