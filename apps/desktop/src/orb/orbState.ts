import type { BrainStatus } from '@ifa/protocol';
import type { AgentUiState } from '../agent/agentStore';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';

/** Orb states (spec §12). */
export type OrbState =
  | 'sleeping'
  | 'listening'
  | 'thinking'
  /** Ifa looks something up in its memory (spec §12, the agumaga chain). */
  | 'consulting'
  | 'acting'
  | 'confirming'
  | 'speaking'
  | 'error'
  | 'offline';

/** Tools whose run shows the orb consulting (step 7's memory lookup). */
export const CONSULT_TOOLS = ['memory_search'] as const;

const consulting = (ui: AgentUiState) =>
  ui.runningTool !== null && (CONSULT_TOOLS as readonly string[]).includes(ui.runningTool.tool);

/** Derives the orb state from a brain status change. */
export function orbStateFromBrain(status: BrainStatus, current: OrbState): OrbState {
  switch (status.kind) {
    case 'starting':
    case 'restarting':
      return 'offline';
    case 'failed':
      return 'error';
    case 'ready':
      return current === 'offline' || current === 'error' ? 'sleeping' : current;
  }
}

/**
 * État de l'orbe d'après le cerveau et le tour de l'agent. Un cerveau non prêt l'emporte
 * (`offline`, ou `error` s'il a échoué) ; une carte de confirmation ouverte garde `confirming`,
 * a screen session keeps `acting`.
 * L'erreur d'un tour dure 4 s (l'interface envoie ensuite `ui:error_expired`). Au repos, les
 * états de la voix (`listening`, `speaking`) restent.
 */
export function orbStateFromAgent(ui: AgentUiState, current: OrbState): OrbState {
  if (ui.brain !== 'ready') return ui.brain === 'failed' ? 'error' : 'offline';
  if (ui.confirm) return 'confirming';
  // Ifa controls the screen until the session ends.
  if (ui.screen.session !== 'off') return 'acting';
  switch (ui.phase) {
    case 'routing':
      return 'thinking';
    case 'thinking':
      return consulting(ui) ? 'consulting' : 'thinking';
    case 'acting':
      return consulting(ui) ? 'consulting' : 'acting';
    case 'confirming':
      return 'confirming';
    case 'error':
      return 'error';
    case 'done':
      return 'sleeping';
    case 'idle':
      return current === 'listening' || current === 'speaking' ? current : 'sleeping';
  }
}

/** The machine's mood from the core's vitals (`orb-vitals`). */
export type VitalsMood = 'calm' | 'busy' | 'hot' | 'sleepy';

export interface OrbVitals {
  mood: VitalsMood;
  /** The app keeping the processor busy (busy only). */
  top: string | null;
  /** Battery left, % (sleepy only). */
  battery: number | null;
}

export const CALM: OrbVitals = { mood: 'calm', top: null, battery: null };

/** An `orb-vitals` payload; anything malformed reads as calm. */
export function parseVitals(p: unknown): OrbVitals {
  const o = (p ?? {}) as Record<string, unknown>;
  const mood = (['calm', 'busy', 'hot', 'sleepy'] as const).find((m) => m === o.mood);
  if (!mood) return CALM;
  return {
    mood,
    top: typeof o.top === 'string' && o.top.trim() ? o.top.slice(0, 40) : null,
    battery: typeof o.battery === 'number' && o.battery >= 0 && o.battery <= 100 ? Math.round(o.battery) : null,
  };
}

/** What hovering the orb says of the mood (`null` when calm). */
export function vitalsHint(v: OrbVitals): string | null {
  const t = fr.orb.vitals;
  switch (v.mood) {
    case 'busy':
      return v.top ? fmt(t.busyApp, { app: v.top }) : t.busy;
    case 'hot':
      return t.hot;
    case 'sleepy':
      return v.battery !== null ? fmt(t.sleepyLevel, { n: v.battery }) : t.sleepy;
    case 'calm':
      return null;
  }
}
