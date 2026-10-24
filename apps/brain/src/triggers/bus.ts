import { randomUUID } from 'node:crypto';
import {
  hotkeyBindingSchema,
  tapBindingSchema,
  triggersConfigCoreSchema,
  type AgentEventMessage,
  type BuiltinAction,
  type HotkeyBinding,
  type TapBinding,
  type TriggerAction,
  type TriggersConfigCore,
} from '@ifa/protocol';
import type { AgentService, AskParams } from '../agent/service.js';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { log } from '../log.js';
import { setSetting } from '../settings/store.js';
import type { CoreClient, SettingsReader } from '../tools/types.js';
import { TRIGGER_RATE_LIMITED_FR } from './phrases.fr.js';

/** One fire per binding within this window. */
export const RULE_MIN_INTERVAL_MS = 1_500;
/** Instruction intents (model turns) per minute, all bindings together. */
export const MAX_INSTRUCTIONS_PER_MINUTE = 10;
const MINUTE = 60_000;

export type FireSource = 'tap' | 'hotkey';
export type FireResult = { ok: boolean; reason?: 'unknown_rule' | 'rate_limited' | 'disabled' };

export interface IntentBusDeps {
  db: Db;
  settings: SettingsReader;
  agent: Pick<AgentService, 'ask'>;
  core: CoreClient;
  /** Manual do-not-disturb; absent: `dnd_toggle` is refused as `disabled`. */
  dnd?: { toggle(): Promise<void> };
  /** The bubble (`agent.event`): the rate-limit warning. */
  emit?: (ev: AgentEventMessage) => void;
  now: () => number;
}

const tap = (id: string, count: 2 | 3, side: TapBinding['pattern']['side'], action: BuiltinAction): TapBinding => ({
  id,
  pattern: { count, side, kind: 'knock' },
  action: { kind: 'builtin', id: action },
});

/** Default tap bindings (owner decision): with a side, right listens/stops and left opens the panel/toggles DND. */
export function defaultTapBindings(sideAvailable: boolean): TapBinding[] {
  return sideAvailable
    ? [tap('right-2', 2, 'right', 'listen'), tap('right-3', 3, 'right', 'stop'), tap('left-2', 2, 'left', 'panel_open'), tap('left-3', 3, 'left', 'dnd_toggle')]
    : [tap('any-2', 2, 'any', 'listen'), tap('any-3', 3, 'any', 'stop')];
}

/** One action per gesture: kind, count and side. */
export const tapKey = (b: TapBinding): string => `${b.pattern.kind}:${b.pattern.count}:${b.pattern.side}`;

/** Valid entries of a stored list, first one wins for a duplicate id or key; invalid entries are ignored. */
function validEntries<T extends { id: string }>(raw: unknown, parse: (v: unknown) => T | null, key: (b: T) => string, max: number): T[] {
  if (!Array.isArray(raw)) return [];
  const ids = new Set<string>();
  const keys = new Set<string>();
  const out: T[] = [];
  for (const entry of raw) {
    const b = parse(entry);
    if (!b || ids.has(b.id) || keys.has(key(b))) continue;
    ids.add(b.id);
    keys.add(key(b));
    out.push(b);
    if (out.length === max) break;
  }
  return out;
}

/**
 * Every intent goes through here: what the owner types or says (`ask`) and what a tap or hotkey they bound fires
 * (`fire`). A builtin action runs without the model; an instruction (the owner's own words, typed in the settings
 * window) starts a turn with the trigger `tap` or `hotkey`. The audit never holds an instruction's text.
 */
export class IntentBus {
  private sideAvailable = false;
  private readonly lastFire = new Map<string, number>();
  private instructions: number[] = [];
  private lastWarning = -Infinity;

  constructor(private readonly deps: IntentBusDeps) {}

  /** Today's `agent.ask` path, unchanged. */
  ask(p: AskParams): { turnId: string } {
    try {
      const res = this.deps.agent.ask(p);
      this.audit(p.trigger, null, 'ask', 'ok');
      return res;
    } catch (e) {
      this.audit(p.trigger, null, 'ask', 'error');
      throw e;
    }
  }

  fire({ source, ruleId }: { source: FireSource; ruleId: string }): FireResult {
    const binding = (source === 'tap' ? this.taps() : this.hotkeys()).find((b) => b.id === ruleId);
    if (!binding) return this.refuse(source, ruleId, null, 'unknown_rule');
    const action = binding.action;
    const label = action.kind === 'builtin' ? `builtin:${action.id}` : 'instruction';
    if (source === 'tap' && (!this.tapsEnabled() || (!this.sideAvailable && (binding as TapBinding).pattern.side !== 'any'))) {
      return this.refuse(source, ruleId, label, 'disabled');
    }
    if (action.kind === 'builtin' && action.id === 'dnd_toggle' && !this.deps.dnd) return this.refuse(source, ruleId, label, 'disabled');

    const now = this.deps.now();
    const key = `${source}:${ruleId}`;
    this.instructions = this.instructions.filter((t) => now - t < MINUTE);
    const tooSoon = now - (this.lastFire.get(key) ?? -Infinity) < RULE_MIN_INTERVAL_MS;
    if (tooSoon || (action.kind === 'instruction' && this.instructions.length >= MAX_INSTRUCTIONS_PER_MINUTE)) {
      this.warnRateLimited(now);
      return this.refuse(source, ruleId, label, 'rate_limited');
    }
    this.lastFire.set(key, now);

    if (action.kind === 'instruction') {
      this.instructions.push(now);
      try {
        this.deps.agent.ask({ text: action.text, trigger: source });
      } catch {
        // The agent is stopping: nothing started.
        return this.refuse(source, ruleId, label, 'disabled');
      }
    } else {
      this.runBuiltin(action);
    }
    this.audit(source, ruleId, label, 'ok');
    return { ok: true };
  }

  /** The core's view: taps the hardware can tell apart (sided ones first: the core takes the first match), no instruction text. */
  config(): TriggersConfigCore {
    const usable = this.taps().filter((b) => this.sideAvailable || b.pattern.side === 'any');
    const sensitivity = this.deps.settings.get('triggers.taps_sensitivity');
    return triggersConfigCoreSchema.parse({
      taps: {
        enabled: this.tapsEnabled(),
        sensitivity: typeof sensitivity === 'number' && sensitivity >= 0 && sensitivity <= 1 ? sensitivity : 0.5,
        sideAvailable: this.sideAvailable,
        bindings: [...usable.filter((b) => b.pattern.side !== 'any'), ...usable.filter((b) => b.pattern.side === 'any')],
      },
      hotkeys: this.hotkeys(),
    });
  }

  /** `triggers.hardware` from the core. Never rewrites the owner's bindings. */
  hardware(report: { sideAvailable: boolean; accelerometer: boolean }): void {
    this.sideAvailable = report.sideAvailable;
  }

  /** `settings.set`: taps turned on for the first time with no bindings get the defaults for this Mac. */
  settingChanged(key: string): void {
    if (key !== 'triggers.taps_enabled' || !this.tapsEnabled()) return;
    if (this.deps.settings.get('triggers.taps') === null) setSetting(this.deps.db, 'triggers.taps', defaultTapBindings(this.sideAvailable));
  }

  private tapsEnabled(): boolean {
    return this.deps.settings.get('triggers.taps_enabled') === true;
  }

  /** One action per gesture (kind, count, side). */
  private taps(): TapBinding[] {
    const parse = (v: unknown) => tapBindingSchema.safeParse(v).data ?? null;
    return validEntries(this.deps.settings.get('triggers.taps'), parse, tapKey, 8);
  }

  private hotkeys(): HotkeyBinding[] {
    const parse = (v: unknown) => hotkeyBindingSchema.safeParse(v).data ?? null;
    return validEntries(this.deps.settings.get('triggers.hotkeys'), parse, (b) => b.id, 12);
  }

  private runBuiltin(action: Extract<TriggerAction, { kind: 'builtin' }>): void {
    const player = this.deps.settings.get('media.player') === 'spotify' ? 'spotify' : 'music';
    const core = this.deps.core;
    const requests: Record<BuiltinAction, () => Promise<unknown>> = {
      listen: () => core.request('voice.listen', {}),
      stop: () => core.request('voice.stop', {}),
      text_input: () => core.request('ui.ask_open', {}),
      panel_open: () => core.request('ui.panel_open', {}),
      dnd_toggle: () => this.deps.dnd!.toggle(),
      media_toggle: () => core.request('system.media', { player, action: 'toggle' }),
      media_next: () => core.request('system.media', { player, action: 'next' }),
    };
    requests[action.id]().catch((e: unknown) => log.error(`trigger action ${action.id} failed (${e instanceof Error ? e.name : 'error'})`));
  }

  private warnRateLimited(now: number): void {
    if (now - this.lastWarning < MINUTE) return;
    this.lastWarning = now;
    this.deps.emit?.({ kind: 'warning', code: 'trigger_rate_limited', detail: TRIGGER_RATE_LIMITED_FR, turnId: randomUUID() });
  }

  private refuse(source: FireSource, ruleId: string, action: string | null, reason: NonNullable<FireResult['reason']>): FireResult {
    this.audit(source, ruleId, action, reason);
    return { ok: false, reason };
  }

  private audit(source: string, ruleId: string | null, action: string | null, outcome: string): void {
    appendAudit(this.deps.db, { actor: 'user', action: 'intent.received', payload: { intentId: randomUUID(), source, ruleId, action, outcome } });
  }
}
