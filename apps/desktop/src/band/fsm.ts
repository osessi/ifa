/**
 * The band's state machine: which live activity it shows, from the core's `band-event`s.
 * Pure (no DOM, no timer): the page feeds it events and the clock, and sets one timeout to the
 * next deadline. Ported in spirit from Coucou `windows/src/island/fsm.ts` and
 * `IslandStateMachine.swift` (MIT, © 2026 Louis Raillé): auto-close of passing states, a held
 * state while an answer is awaited; Ifa's states and priorities are its own.
 */

export const BAND_KINDS = ['call', 'drop', 'dictation', 'meeting', 'proposal', 'update', 'notice'] as const;
export type BandKind = (typeof BAND_KINDS)[number];
export type BandState = 'hidden' | BandKind;

/** Most urgent first: a call beats everything, a passing notice yields to everything. */
export const PRIORITY: readonly BandKind[] = BAND_KINDS;

/** A notice folds on its own after this long. */
export const NOTICE_MS = 4000;

/**
 * What stays visible while a full-screen window is in front (a film, a presentation): a call,
 * and what the owner is doing right now. Proposals, updates and notices wait.
 */
export const SHOWN_IN_FULLSCREEN: readonly BandKind[] = ['call', 'drop', 'dictation', 'meeting'];

/** Why a notice shows (the page words it; never text from outside Ifa). */
export const NOTICE_KEYS = ['filesReceived', 'folderRefused', 'tooMany', 'tooLarge', 'notFile', 'unavailable', 'updateFailed', 'updateDeferred', 'meetingMic', 'meetingProcessing', 'meetingReady', 'meetingFailed', 'voicesCorrupt', 'meetingWaiting', 'meetingEmpty'] as const;
export type NoticeKey = (typeof NOTICE_KEYS)[number];

/** Where a dictation is (`listening` when absent); the band gets text only as `preview` (live text). */
export const DICTATION_PHASES = ['listening', 'transcribing', 'copied', 'error'] as const;
export type DictationPhase = (typeof DICTATION_PHASES)[number];
/** Why a dictation was not pasted (« Copier » offered) or failed. */
export const DICTATION_REASONS = ['secure', 'noField', 'focusChanged', 'notTypable', 'noRead', 'accessibility', 'unreadable', 'failed', 'mic', 'micPermission', 'asr', 'asrModel', 'asrTimeout', 'crashed'] as const;
export type DictationReason = (typeof DICTATION_REASONS)[number];

export interface BandData {
  /** Call: who and through which app (untrusted, shown as plain text). */
  caller?: string;
  app?: string;
  /** Call: the core's id of the ringing call, sent back with the card's buttons. */
  callId?: number;
  /** The app's own icon as the system shows it (`data:image/png`, read by the core, never bundled). */
  icon?: string;
  /** Update: the version on offer. */
  version?: string;
  /** Meeting: the computer's sound could not be recorded. */
  micOnly?: boolean;
  /** Notice. */
  notice?: NoticeKey;
  count?: number;
  /** Dictation. */
  phase?: DictationPhase;
  reason?: DictationReason;
  /** Dictation: the end of the text so far, while the owner speaks (a streaming model only). */
  preview?: string;
}

export interface BandItem {
  since: number;
  /** When it folds on its own (`null`: when the core ends it). */
  until: number | null;
  /** Started while a full-screen window was in front. */
  fullscreen: boolean;
  data: BandData;
}

export interface BandModel {
  items: Partial<Record<BandKind, BandItem>>;
  /** Live voice level 0..1 (dictation, meeting). */
  level: number;
}

export type BandEvent =
  | { type: 'start'; kind: BandKind; data?: BandData; ttlMs?: number; fullscreen?: boolean }
  | { type: 'end'; kind: BandKind }
  | { type: 'level'; level: number }
  | { type: 'tick' };

export const INITIAL_BAND: BandModel = { items: {}, level: 0 };

/** Characters of live dictation text the band keeps (its end). */
export const PREVIEW_MAX = 120;

/** Bounded plain strings: names from a banner can be anything. */
const TEXT_MAX = 120;
const str = (v: unknown): string | undefined => (typeof v === 'string' && v.length > 0 ? v.slice(0, TEXT_MAX) : undefined);
const isKind = (v: unknown): v is BandKind => BAND_KINDS.includes(v as BandKind);
/** A small PNG from the core, nothing else (no URL, no SVG). */
export const isIcon = (v: unknown): v is string => typeof v === 'string' && v.length <= 200_000 && /^data:image\/png;base64,[A-Za-z0-9+/]+=*$/.test(v);

function parseData(raw: unknown): BandData {
  if (!raw || typeof raw !== 'object') return {};
  const r = raw as Record<string, unknown>;
  const data: BandData = {};
  const caller = str(r.caller);
  const app = str(r.app);
  const version = str(r.version);
  if (caller) data.caller = caller;
  if (app) data.app = app;
  if (version) data.version = version;
  if (isIcon(r.icon)) data.icon = r.icon;
  if (Number.isSafeInteger(r.callId) && (r.callId as number) > 0) data.callId = r.callId as number;
  if (r.micOnly === true) data.micOnly = true;
  if (NOTICE_KEYS.includes(r.notice as NoticeKey)) data.notice = r.notice as NoticeKey;
  if (DICTATION_PHASES.includes(r.phase as DictationPhase)) data.phase = r.phase as DictationPhase;
  if (DICTATION_REASONS.includes(r.reason as DictationReason)) data.reason = r.reason as DictationReason;
  // Shown as plain text, its end only.
  if (typeof r.preview === 'string' && r.preview.length > 0) data.preview = Array.from(r.preview).slice(-PREVIEW_MAX).join('');
  if (Number.isInteger(r.count) && (r.count as number) >= 0 && (r.count as number) <= 1000) data.count = r.count as number;
  return data;
}

/** A `band-event` payload, or `null` when it is not one. */
export function parseBandEvent(raw: unknown): BandEvent | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  if (r.type === 'level') return typeof r.level === 'number' && Number.isFinite(r.level) ? { type: 'level', level: Math.min(1, Math.max(0, r.level)) } : null;
  if (!isKind(r.kind)) return null;
  if (r.type === 'end') return { type: 'end', kind: r.kind };
  if (r.type !== 'start') return null;
  const ev: BandEvent = { type: 'start', kind: r.kind, data: parseData(r.data) };
  if (typeof r.ttlMs === 'number' && r.ttlMs > 0 && r.ttlMs <= 60_000) ev.ttlMs = r.ttlMs;
  if (r.fullscreen === true) ev.fullscreen = true;
  return ev;
}

/** A dictation that has something to say (« Copier », an error) takes a notice's shape. */
export const dictationSays = (item?: BandItem): boolean => item?.data.phase === 'copied' || item?.data.phase === 'error';

/** Drops the items whose time is up. */
function expire(items: BandModel['items'], now: number): BandModel['items'] {
  const kept: BandModel['items'] = {};
  for (const k of BAND_KINDS) {
    const it = items[k];
    if (it && (it.until === null || it.until > now)) kept[k] = it;
  }
  return kept;
}

/** The next model after `ev` at `now` (ms). */
export function next(s: BandModel, ev: BandEvent, now: number): BandModel {
  const items = expire(s.items, now);
  switch (ev.type) {
    case 'start': {
      const old = items[ev.kind];
      const ttl = ev.ttlMs ?? (ev.kind === 'notice' ? NOTICE_MS : null);
      items[ev.kind] = {
        // A live activity keeps its start (its timer runs on); a new notice starts afresh.
        since: old && ev.kind !== 'notice' ? old.since : now,
        until: ttl === null ? null : now + ttl,
        fullscreen: ev.fullscreen ?? false,
        data: ev.data ?? {},
      };
      return { ...s, items };
    }
    case 'end':
      delete items[ev.kind];
      return { items, level: ev.kind === 'dictation' || ev.kind === 'meeting' ? 0 : s.level };
    case 'level':
      return { items, level: ev.level };
    default:
      return { ...s, items };
  }
}

/** What the band shows at `now`: the most urgent live item that may show. */
export function visible(s: BandModel, now: number): BandState {
  const items = expire(s.items, now);
  for (const k of PRIORITY) {
    const it = items[k];
    if (it && (!it.fullscreen || SHOWN_IN_FULLSCREEN.includes(k))) return k;
  }
  return 'hidden';
}

/** When something folds on its own next (`null`: nothing will). */
export function nextDeadline(s: BandModel): number | null {
  const times = Object.values(s.items)
    .map((it) => it.until)
    .filter((t): t is number => t !== null);
  return times.length ? Math.min(...times) : null;
}
