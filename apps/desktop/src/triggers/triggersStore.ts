/**
 * Pure logic of the « Déclencheurs » settings: taps (bindings, calibration view), hotkeys, event automations. The
 * bounds mirror the protocol (`packages/protocol/src/triggers.ts`); the brain checks every value again when it reads
 * it, and the core re-reads `triggers.config` after each `triggers.*` setting.
 */
import {
  MAX_HOTKEY_BINDINGS,
  MAX_TAP_BINDINGS,
  hotkeyBindingSchema,
  tapBindingSchema,
  type Automation,
  type BuiltinAction,
  type HotkeyBinding,
  type TapBinding,
  type TapPattern,
} from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';

export type Invoke = <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

export const KEYS = {
  tapsEnabled: 'triggers.taps_enabled',
  sensitivity: 'triggers.taps_sensitivity',
  taps: 'triggers.taps',
  hotkeys: 'triggers.hotkeys',
} as const;

export const BUILTIN_ACTIONS: readonly BuiltinAction[] = ['listen', 'stop', 'text_input', 'panel_open', 'dnd_toggle', 'media_toggle', 'media_next'];

const tap = (id: string, count: 2 | 3, side: TapPattern['side'], action: BuiltinAction): TapBinding => ({
  id,
  pattern: { count, side, kind: 'knock' },
  action: { kind: 'builtin', id: action },
});

/**
 * « Bonjour » preset: a double clap tells Ifa the owner's morning routine, in their own words, which they then edit
 * like any instruction. Never added on its own: only from the owner's click.
 */
export const bonjourPreset = (): TapBinding => ({
  id: 'bonjour',
  pattern: { count: 2, side: 'any', kind: 'clap' },
  action: { kind: 'instruction', text: fr.triggers.taps.bonjour.instruction },
});

/** Same defaults as the brain (`triggers/bus.ts`, owner decision 2). */
export function defaultTapBindings(sideAvailable: boolean): TapBinding[] {
  return sideAvailable
    ? [tap('right-2', 2, 'right', 'listen'), tap('right-3', 3, 'right', 'stop'), tap('left-2', 2, 'left', 'panel_open'), tap('left-3', 3, 'left', 'dnd_toggle')]
    : [tap('any-2', 2, 'any', 'listen'), tap('any-3', 3, 'any', 'stop')];
}

export type BindingCheck = 'ok' | 'invalid' | 'duplicate' | 'full';

/** A new or edited binding against the others: protocol shape, one action per gesture or per keys, the caps. */
export function validateBinding(kind: 'tap' | 'hotkey', b: unknown, others: readonly (TapBinding | HotkeyBinding)[]): BindingCheck {
  const parsed = (kind === 'tap' ? tapBindingSchema : hotkeyBindingSchema).safeParse(b);
  if (!parsed.success) return 'invalid';
  const rest = others.filter((o) => o.id !== parsed.data.id);
  if (rest.length >= (kind === 'tap' ? MAX_TAP_BINDINGS : MAX_HOTKEY_BINDINGS)) return 'full';
  const key = (o: TapBinding | HotkeyBinding) => ('pattern' in o ? `${o.pattern.kind ?? 'knock'}:${o.pattern.count}:${o.pattern.side}` : o.accelerator);
  return rest.some((o) => key(o) === key(parsed.data)) ? 'duplicate' : 'ok';
}

/** A fresh rule id (`^[a-z0-9-]{1,32}$`) not in `taken`. */
export function newRuleId(prefix: string, taken: readonly { id: string }[]): string {
  for (let n = 1; ; n++) {
    const id = `${prefix}-${n}`;
    if (!taken.some((t) => t.id === id)) return id;
  }
}

/** How a tap binding reads, and whether this Mac can use it (a side needs two microphones and a calibration). */
export function tapRow(b: TapBinding, sideAvailable: boolean): { label: string; inactive: boolean } {
  if (b.pattern.kind === 'clap') return { label: fr.triggers.taps.clapBinding, inactive: false };
  return {
    label: fmt(fr.triggers.taps.binding, { count: b.pattern.count, side: fr.triggers.taps.side[b.pattern.side] }),
    inactive: !sideAvailable && b.pattern.side !== 'any',
  };
}

/** The side choices offered: left and right only when this Mac can tell them. */
export const sideChoices = (sideAvailable: boolean): TapPattern['side'][] => (sideAvailable ? ['any', 'left', 'right'] : ['any']);

export function actionLabel(a: TapBinding['action']): string {
  return a.kind === 'builtin' ? fr.triggers.actions.builtin[a.id] : `${fr.triggers.actions.instruction.replace(' …', '')} « ${a.text} »`;
}

export interface HotkeyStatus {
  id: string;
  ok: boolean;
  error: 'invalid' | 'duplicate' | 'conflicts_text_shortcut' | 'taken' | null;
}

export const hotkeyStatusLabel = (s: HotkeyStatus | undefined): string | null =>
  s ? (s.ok ? fr.triggers.hotkeys.status.ok : fr.triggers.hotkeys.status[s.error ?? 'invalid']) : null;

export interface TapHeard {
  kind: 'knock' | 'clap';
  count: number;
  side: 'left' | 'right' | null;
  confidence: number;
}

export const heardLabel = (h: TapHeard): string =>
  h.kind === 'clap'
    ? fr.triggers.taps.heardClap
    : h.side ? fmt(fr.triggers.taps.heardSide, { count: h.count, side: fr.triggers.taps.sideShort[h.side] }) : fmt(fr.triggers.taps.heard, { count: h.count });

/** Result of `folder_pick`. */
export interface FolderPick {
  ok: boolean;
  path?: string;
  reason?: string;
}

export interface TriggersState {
  loaded: boolean;
  enabled: boolean;
  sensitivity: number;
  sideAvailable: boolean;
  /** Stored bindings (the defaults for this Mac when none are stored). */
  taps: TapBinding[];
  hotkeys: HotkeyBinding[];
  statuses: Record<string, HotkeyStatus>;
  testing: boolean;
  /** Last patterns heard in test mode, newest first. */
  heard: TapHeard[];
  side: 'idle' | 'waiting' | 'ok' | 'failed' | 'unavailable';
  /** Event automations only (scheduled ones live in the panel). */
  events: Automation[];
  folder: FolderPick | null;
}

export const initialTriggers: TriggersState = {
  loaded: false,
  enabled: false,
  sensitivity: 0.5,
  sideAvailable: false,
  taps: defaultTapBindings(false),
  hotkeys: [],
  statuses: {},
  testing: false,
  heard: [],
  side: 'idle',
  events: [],
  folder: null,
};

export type TriggersEvent =
  | { kind: 'loaded'; enabled: unknown; sensitivity: unknown; taps: unknown; hotkeys: unknown; sideAvailable: boolean }
  | { kind: 'statuses'; statuses: HotkeyStatus[] }
  | { kind: 'automations'; items: Automation[] }
  | { kind: 'enabled'; on: boolean }
  | { kind: 'sensitivity'; value: number }
  | { kind: 'taps'; bindings: TapBinding[] }
  | { kind: 'hotkeys'; bindings: HotkeyBinding[] }
  | { kind: 'testing'; on: boolean }
  | { kind: 'tap_detected'; heard: TapHeard }
  | { kind: 'side_waiting' | 'side_unavailable' }
  | { kind: 'side_calibrated'; ok: boolean }
  | { kind: 'folder'; result: FolderPick };

const HEARD_KEPT = 5;
const valid = <T>(raw: unknown, parse: (v: unknown) => T | null): T[] =>
  Array.isArray(raw) ? raw.map(parse).filter((b): b is T => b !== null) : [];

export function reduceTriggers(s: TriggersState, ev: TriggersEvent): TriggersState {
  switch (ev.kind) {
    case 'loaded': {
      const taps = Array.isArray(ev.taps) ? valid(ev.taps, (v) => tapBindingSchema.safeParse(v).data ?? null) : defaultTapBindings(ev.sideAvailable);
      const sens = typeof ev.sensitivity === 'number' && ev.sensitivity >= 0 && ev.sensitivity <= 1 ? ev.sensitivity : 0.5;
      return {
        ...s,
        loaded: true,
        enabled: ev.enabled === true,
        sensitivity: sens,
        sideAvailable: ev.sideAvailable,
        taps,
        hotkeys: valid(ev.hotkeys, (v) => hotkeyBindingSchema.safeParse(v).data ?? null),
      };
    }
    case 'statuses':
      return { ...s, statuses: Object.fromEntries(ev.statuses.map((x) => [x.id, x])) };
    case 'automations':
      return { ...s, events: ev.items.filter((a) => a.on !== null) };
    case 'enabled':
      return { ...s, enabled: ev.on };
    case 'sensitivity':
      return { ...s, sensitivity: ev.value };
    case 'taps':
      return { ...s, taps: ev.bindings };
    case 'hotkeys':
      return { ...s, hotkeys: ev.bindings };
    case 'testing':
      return { ...s, testing: ev.on, heard: ev.on ? [] : s.heard, side: ev.on ? s.side : s.side === 'waiting' ? 'idle' : s.side };
    case 'tap_detected':
      return s.testing ? { ...s, heard: [ev.heard, ...s.heard].slice(0, HEARD_KEPT) } : s;
    case 'side_waiting':
      return { ...s, testing: true, heard: [], side: 'waiting' };
    case 'side_unavailable':
      return { ...s, side: 'unavailable' };
    case 'side_calibrated':
      return { ...s, side: ev.ok ? 'ok' : 'failed', sideAvailable: s.sideAvailable || ev.ok };
    case 'folder':
      return { ...s, folder: ev.result.reason === 'cancelled' ? s.folder : ev.result };
  }
}

/** A `tap-detected` payload from the core (anything else is ignored). */
export function parseHeard(p: unknown): TapHeard | null {
  const o = p as Partial<TapHeard> | null;
  if (!o || typeof o.count !== 'number' || typeof o.confidence !== 'number') return null;
  return { kind: o.kind === 'clap' ? 'clap' : 'knock', count: o.count, side: o.side === 'left' || o.side === 'right' ? o.side : null, confidence: o.confidence };
}

/** Everything the tab shows, read on open. Never `folder_pick`: the macOS folder prompt only follows a click. */
export async function loadTriggers(invoke: Invoke): Promise<TriggersEvent[]> {
  const get = (key: string) => invoke<unknown>('settings_get', { key }).catch(() => null);
  const [enabled, sensitivity, taps, hotkeys, hw, statuses, automations] = await Promise.all([
    get(KEYS.tapsEnabled),
    get(KEYS.sensitivity),
    get(KEYS.taps),
    get(KEYS.hotkeys),
    invoke<{ sideAvailable: boolean }>('taps_hardware').catch(() => ({ sideAvailable: false })),
    invoke<HotkeyStatus[]>('hotkeys_status').catch(() => []),
    invoke<{ items: Automation[] }>('automations_list').catch(() => ({ items: [] })),
  ]);
  return [
    // A missing answer reads as nothing (no side, no status, no automation).
    { kind: 'loaded', enabled, sensitivity, taps, hotkeys, sideAvailable: hw?.sideAvailable === true },
    { kind: 'statuses', statuses: Array.isArray(statuses) ? statuses : [] },
    { kind: 'automations', items: Array.isArray(automations?.items) ? automations.items : [] },
  ];
}

/** The owner's click on « Choisir un dossier »: the system picker, then macOS may ask once. */
export async function pickFolder(invoke: Invoke): Promise<TriggersEvent> {
  try {
    return { kind: 'folder', result: (await invoke<FolderPick | null>('folder_pick')) ?? { ok: false, reason: 'other' } };
  } catch {
    return { kind: 'folder', result: { ok: false, reason: 'other' } };
  }
}

export function folderMessage(f: FolderPick): { text: string; error: boolean } {
  if (f.ok && f.path) return { text: fmt(fr.triggers.events.folder.accepted, { path: f.path }), error: false };
  const reasons: Record<string, string> = fr.triggers.events.folder.reason;
  return { text: (f.reason && Object.hasOwn(reasons, f.reason) ? reasons[f.reason] : reasons.other) ?? reasons.other!, error: true };
}

/**
 * « Avant un rendez-vous » needs a calendar source the owner chose, usable under its policy — the same rule as the
 * brain's `CalendarSoon.allowed()`: « Refusé » on `calendar` refuses all; the web calendar alone also needs its own
 * `google_calendar_web` policy not to be « Refusé ».
 */
export function calendarCondition(calendarSources: unknown, privacy: unknown): { ok: true } | { ok: false; reason: 'noSource' | 'refused' } {
  const sources = Array.isArray(calendarSources) ? calendarSources.filter((c) => c === 'macos' || c === 'google_web') : [];
  if (sources.length === 0) return { ok: false, reason: 'noSource' };
  const p = typeof privacy === 'object' && privacy !== null && !Array.isArray(privacy) ? (privacy as Record<string, unknown>) : {};
  const refused = (source: string) => Object.hasOwn(p, source) && p[source] === 'refuse';
  if (refused('calendar')) return { ok: false, reason: 'refused' };
  return sources.includes('macos') || !refused('google_calendar_web') ? { ok: true } : { ok: false, reason: 'refused' };
}

export const CALENDAR_MIN = 1;
export const CALENDAR_MAX = 240;
const PATTERN_RE = /^[^/\n]{1,64}$/;

/**
 * The owner's request, in their words, sent as a typed turn: the agent proposes the automation on the usual card
 * (`automation_create`, owner-confirmed). `null` when a field is out of bounds.
 */
export function eventRequest(
  r: { kind: 'file'; path: string; pattern: string; instruction: string } | { kind: 'calendar'; minutes: number; title: string; instruction: string },
): string | null {
  const instruction = r.instruction.trim();
  if (!instruction || instruction.length > 400) return null;
  const E = fr.triggers.events;
  if (r.kind === 'file') {
    const pattern = r.pattern.trim();
    if (!r.path.startsWith('/') || (pattern && !PATTERN_RE.test(pattern))) return null;
    return fmt(E.fileText, { path: r.path, pattern: pattern ? fmt(E.patternText, { pattern }) : '', instruction });
  }
  const title = r.title.trim();
  if (!Number.isInteger(r.minutes) || r.minutes < CALENDAR_MIN || r.minutes > CALENDAR_MAX || title.length > 80) return null;
  return fmt(E.calendarText, { n: r.minutes, title: title ? fmt(E.titleText, { title }) : '', instruction });
}
