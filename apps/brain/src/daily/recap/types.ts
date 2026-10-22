import type { AutomationRunStatus, ImportanceCategory } from '@ifa/protocol';
import type { SettingsReader } from '../../tools/types.js';
import type { Weather } from '../../tools/weather.js';

// Recap sources: each one collects the items of a time window, or says why it cannot.

/** Characters of `RecapItem.text` at most. */
export const RECAP_TEXT_MAX = 2000;

export interface RecapItem {
  /** Source whose privacy policy applies to the item (a notice keeps its app's source, e.g. `whatsapp`). */
  sourceId: string;
  externalId: string;
  at: number;
  kind: 'message' | 'email' | 'event' | 'reminder' | 'task' | 'notice' | 'weather';
  from: string | null;
  subject: string | null;
  /** ≤ `RECAP_TEXT_MAX` characters. */
  text: string;
  /** Owner's or Ifa's own text, cleared for speech; external text is never trusted. */
  trusted: boolean;
  /** Pre-set by internal sources; external items are classified by the triage. */
  category?: ImportanceCategory;
  /** Weather items: the structured forecast the spoken recap is built from (never the provider's text). */
  weather?: Weather;
  /** Automation runs: the run's status (importance and the spoken count). */
  automation?: AutomationRunStatus;
}

export type UnavailableReason =
  | 'needs_screen_control'
  | 'permission'
  | 'offline'
  | 'no_home_city'
  | 'busy'
  | 'not_signed_in'
  | 'screen_off'
  | 'refused'
  | 'interrupted'
  | 'error';

export type CollectResult = { status: 'ok'; items: RecapItem[] } | { status: 'unavailable'; reason: UnavailableReason };

export interface RecapSource {
  /** Also the key of `recap.sources` and of `privacy.sources`. */
  id: string;
  kind: 'internal' | 'network' | 'system' | 'screen';
  labelFr: string;
  /** Absent: always offered. False: not enabled (e.g. a calendar the owner has not picked). */
  available?(settings: SettingsReader): boolean;
  /** Its own collect deadline (screen reads); default the recap's `COLLECT_TIMEOUT_MS`. */
  timeoutMs?: number;
  collect(w: { since: number; until: number }, ctx: { signal: AbortSignal; now: number }): Promise<CollectResult>;
}

export const unavailable = (reason: UnavailableReason): CollectResult => ({ status: 'unavailable', reason });

export const capText = (s: string) => Array.from(s).slice(0, RECAP_TEXT_MAX).join('');
