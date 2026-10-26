/**
 * Pure logic of the « Quotidien » settings and the sensitive-sources control: setting keys, validation, rows with
 * their defaults. The defaults mirror the brain (`legba/sources.ts`, `daily/notices.ts`, `daily/service.ts`,
 * `daily/recap/run.ts`), which checks every value again when it reads it. Nothing here writes `activity.*`
 * (step 7's Memory settings own activity tracking).
 */
import type { SourcePolicy } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';

export type Invoke = <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

export const KEYS = {
  firstName: 'user.first_name',
  homeCity: 'user.home_city',
  greeting: 'voice.greeting',
  recapEnabled: 'recap.enabled',
  dayStart: 'recap.day_starts_at',
  spokenMax: 'recap.spoken_max_items',
  recapSources: 'recap.sources',
  calendarSources: 'calendar.sources',
  prealert: 'reminders.prealert_min',
  channel: 'reminders.channel',
  repeatMin: 'reminders.repeat_min',
  maxRepeats: 'reminders.max_repeats',
  notifySources: 'notify.sources',
  autoQuiet: 'notify.auto_quiet',
  quietApps: 'notify.quiet_apps',
  dndUntil: 'notify.dnd_until',
  privacy: 'privacy.sources',
  privacyLegacy: 'privacy.local_only_sources',
  recapScreen: 'tasks.recap_screen',
} as const;
export type DailyField = keyof typeof KEYS;

const FIRST_NAME_RE = /^[\p{L}][\p{L} '’-]{0,39}$/u;

/** Trimmed first name; '' when blank (clears it); null when not shaped like a name (same rule as the brain). */
export function validateFirstName(raw: string): string | null {
  const v = raw.trim();
  if (v === '') return '';
  return v.length <= 40 && FIRST_NAME_RE.test(v) ? v : null;
}

// Same rule as the brain (`daily/user.ts`): the city goes to the geocoder and on recap cards.
const HOME_CITY_RE = /^[\p{L}][\p{L}\p{M} '’.-]{0,79}$/u;

/** Trimmed home city; '' when blank (clears it); null when not shaped like a city name. */
export function validateHomeCity(raw: string): string | null {
  const v = raw.trim();
  if (v === '') return '';
  return HOME_CITY_RE.test(v) ? v : null;
}

const BUNDLE_ID_RE = /^[A-Za-z0-9.-]{1,255}$/;
/** Quiet apps at most (the core's cap). */
export const QUIET_APPS_MAX = 64;

export function validateQuietApp(raw: string): string | null {
  const v = raw.trim();
  return BUNDLE_ID_RE.test(v) ? v : null;
}

/** One bundle id per line. Blank → null: the core's default recorders apply. Over the cap, the extra lines are bad. */
export function parseQuietApps(text: string): { ids: string[] | null; bad: string[] } {
  const lines = text.split('\n').map((l) => l.trim()).filter(Boolean);
  const ids: string[] = [];
  const bad: string[] = [];
  for (const l of lines) {
    const id = validateQuietApp(l);
    if (id === null || ids.length >= QUIET_APPS_MAX) bad.push(l);
    else if (!ids.includes(id)) ids.push(id);
  }
  return { ids: ids.length ? ids : null, bad };
}

/** A number of minutes as shown in the selects: « Aucune », « 5 min », « 1 h », « 1 h 30 ». */
export function snoozeLabel(min: number): string {
  const d = fr.prefs.daily.duration;
  if (min <= 0) return d.none;
  if (min < 60) return fmt(d.min, { n: min });
  const h = Math.floor(min / 60);
  const m = min % 60;
  return m ? fmt(d.hm, { h, m: String(m).padStart(2, '0') }) : fmt(d.h, { h });
}

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
const own = (r: Record<string, unknown>, k: string) => (Object.hasOwn(r, k) ? r[k] : undefined);

/** Sources with a three-way control: the brain's `KNOWN_SOURCES` without `activity` (always local, step 7). */
export const SENSITIVE_SOURCES = ['calendar', 'dictation', 'files', 'gmail', 'mail', 'meetings', 'messages', 'screen', 'weather', 'whatsapp'] as const;
const DEFAULT_POLICY: Readonly<Record<string, SourcePolicy>> = { whatsapp: 'local', dictation: 'local' };
const POLICIES: readonly SourcePolicy[] = ['online', 'local', 'refuse'];
const STRICTNESS: Readonly<Record<SourcePolicy, number>> = { online: 0, local: 1, refuse: 2 };
const stricter = (a: SourcePolicy, b: SourcePolicy) => (STRICTNESS[a] >= STRICTNESS[b] ? a : b);
const SOURCE_RE = /^[a-z_]{1,32}$/;

export interface SourceRow {
  source: string;
  policy: SourcePolicy;
  isDefault: boolean;
}

/** Valid entries of the legacy local-only list, when it applies (no `privacy.sources` record); null otherwise. */
function legacyList(policies: unknown, legacy: unknown): string[] | null {
  if (isRecord(policies) || !Array.isArray(legacy) || !legacy.every((x) => typeof x === 'string' && SOURCE_RE.test(x))) return null;
  return legacy as string[];
}

/**
 * One row per sensitive source, as the brain reads `privacy.sources` (or, when it is absent, the legacy local-only
 * list over the defaults: the stricter wins).
 */
export function sourceRows(policies: unknown, legacy?: unknown): SourceRow[] {
  const list = legacyList(policies, legacy);
  return SENSITIVE_SOURCES.map((source) => {
    if (list) return { source, policy: stricter(list.includes(source) ? 'local' : 'online', DEFAULT_POLICY[source] ?? 'online'), isDefault: false };
    const v = isRecord(policies) ? own(policies, source) : undefined;
    const stored = POLICIES.includes(v as SourcePolicy) ? (v as SourcePolicy) : null;
    return { source, policy: stored ?? DEFAULT_POLICY[source] ?? 'online', isDefault: stored === null };
  });
}

/**
 * The full `privacy.sources` map to save: every legacy entry (shown or not) as `local`, every shown row, other entries
 * kept as they are, then the owner's choice. A first save from the legacy list never loosens a source.
 */
export function withSourcePolicy(policies: unknown, legacy: unknown, source: string, policy: SourcePolicy): Record<string, SourcePolicy> {
  const next: Record<string, SourcePolicy> = Object.create(null);
  for (const s of legacyList(policies, legacy) ?? []) next[s] = 'local';
  if (isRecord(policies)) for (const [k, v] of Object.entries(policies)) if (POLICIES.includes(v as SourcePolicy)) next[k] = v as SourcePolicy;
  for (const r of sourceRows(policies, legacy)) next[r.source] = r.policy;
  next[source] = policy;
  return { ...next };
}

export type NoticeChannel = 'voice' | 'bubble' | 'recap' | 'off';
export const NOTICE_CHANNELS: readonly NoticeChannel[] = ['voice', 'bubble', 'recap', 'off'];
const DEFAULT_NOTICE: Readonly<Record<string, NoticeChannel>> = { ifa: 'voice', calendar: 'voice', gmail: 'voice', whatsapp: 'bubble', messages: 'bubble' };

export function noticeRows(raw: unknown): { source: string; channel: NoticeChannel; isDefault: boolean }[] {
  return Object.keys(DEFAULT_NOTICE).map((source) => {
    const v = isRecord(raw) ? own(raw, source) : undefined;
    const stored = NOTICE_CHANNELS.includes(v as NoticeChannel) ? (v as NoticeChannel) : null;
    return { source, channel: stored ?? DEFAULT_NOTICE[source]!, isDefault: stored === null };
  });
}

export type CalendarChoice = 'macos' | 'google_web';
export type RecapNote = 'screen_read' | 'screen_off' | 'needs_screen_permission' | 'refused' | 'no_home_city' | 'no_calendar';
export type ScreenPermissions = Record<'screenRecording' | 'accessibility', 'granted' | 'denied' | 'unsupported'>;
const RECAP_SOURCES = ['ifa', 'calendar', 'notices', 'weather', 'gmail', 'whatsapp'] as const;
const SCREEN_SOURCES: readonly string[] = ['gmail', 'whatsapp'];

/** Per-source recap switches (`recap.sources[id] === false` turns one off) and why a source would bring nothing. */
export function recapRows(s: {
  recapSources: unknown;
  calendarSources: CalendarChoice[];
  homeCity: string | null;
  policies: unknown;
  /** `tasks.recap_screen` and the screen permissions (null: unknown): the screen sources' live state. */
  recapScreen: 'announce' | 'off';
  screen: ScreenPermissions | null;
}) {
  const policies = sourceRows(s.policies);
  const screenNote: RecapNote =
    s.recapScreen === 'off'
      ? 'screen_off'
      : s.screen?.screenRecording === 'granted' && s.screen.accessibility === 'granted'
        ? 'screen_read'
        : 'needs_screen_permission';
  return RECAP_SOURCES.map((id) => {
    const note: RecapNote | null =
      policies.find((p) => p.source === id)?.policy === 'refuse'
        ? 'refused'
        : SCREEN_SOURCES.includes(id)
          ? screenNote
          : id === 'weather' && !s.homeCity
            ? 'no_home_city'
            : id === 'calendar' && !s.calendarSources.includes('macos')
              ? 'no_calendar'
              : null;
    return { id, on: !(isRecord(s.recapSources) && own(s.recapSources, id) === false), note };
  });
}

export type CalendarStatus = 'granted' | 'denied' | 'not_determined' | 'restricted' | 'unsupported';

const str = (v: unknown) => (typeof v === 'string' ? v : null);
const int = (v: unknown, min: number, max: number) => (typeof v === 'number' && Number.isInteger(v) && v >= min && v <= max ? v : null);

/** Every value the tab shows, with the brain's defaults. Reads only: `settings_get` and the prompt-free `calendar_status`. */
export async function loadDaily(invoke: Invoke) {
  const fields = Object.keys(KEYS) as DailyField[];
  const got = await Promise.all(fields.map((f) => invoke<unknown>('settings_get', { key: KEYS[f] }).catch(() => null)));
  const v = Object.fromEntries(fields.map((f, i) => [f, got[i]])) as Record<DailyField, unknown>;
  const calendarStatus = await invoke<CalendarStatus>('calendar_status').catch((): CalendarStatus => 'unsupported');
  const screen = await readScreenPermissions(invoke);
  const day = str(v.dayStart);
  const channel = str(v.channel);
  return {
    firstName: str(v.firstName) ?? '',
    homeCity: str(v.homeCity) ?? '',
    greeting: v.greeting !== false,
    recapEnabled: v.recapEnabled !== false,
    dayStart: day && /^([01]\d|2[0-3]):[0-5]\d$/.test(day) ? day : '05:00',
    spokenMax: int(v.spokenMax, 0, 20) ?? 3,
    recapSources: v.recapSources,
    calendarSources: Array.isArray(v.calendarSources)
      ? v.calendarSources.filter((c): c is CalendarChoice => c === 'macos' || c === 'google_web')
      : [],
    prealert: int(v.prealert, 0, 1440) ?? 5,
    channel: channel === 'voice' || channel === 'bubble' || channel === 'both' ? channel : 'both',
    repeatMin: int(v.repeatMin, 1, 1440) ?? 10,
    maxRepeats: int(v.maxRepeats, 1, 1000),
    notifySources: v.notifySources,
    autoQuiet: v.autoQuiet !== false,
    quietApps: Array.isArray(v.quietApps) ? v.quietApps.filter((x): x is string => typeof x === 'string') : null,
    dndUntil: int(v.dndUntil, 0, Number.MAX_SAFE_INTEGER),
    privacy: v.privacy,
    privacyLegacy: v.privacyLegacy,
    recapScreen: v.recapScreen === 'off' ? ('off' as const) : ('announce' as const),
    calendarStatus,
    screen,
  };
}

/** Both screen permissions, never prompting; null when unknown. */
export async function readScreenPermissions(invoke: Invoke): Promise<ScreenPermissions | null> {
  const p = await invoke<unknown>('screen_permissions').catch(() => null);
  return isRecord(p) && typeof p.screenRecording === 'string' && typeof p.accessibility === 'string' ? (p as ScreenPermissions) : null;
}
export type DailyValues = Awaited<ReturnType<typeof loadDaily>>;

export function saveDaily(invoke: Invoke, field: Exclude<DailyField, 'dndUntil'>, value: unknown): Promise<unknown> {
  return invoke('settings_set', { key: KEYS[field], value });
}

/** Ticking or unticking a calendar only changes the saved choice; the prompt is the button's alone (`requestCalendarAccess`). */
export const toggleCalendar = (current: CalendarChoice[], choice: CalendarChoice, on: boolean): CalendarChoice[] =>
  on ? [...new Set([...current, choice])] : current.filter((c) => c !== choice);

/**
 * Saves one after another, each built from the state the previous save left: two quick clicks never lose a change.
 * A failed save leaves that state as it was.
 */
export function serialUpdater<T>(initial: T, write: (next: T) => Promise<unknown>): (change: (cur: T) => T) => Promise<T> {
  let saved = initial;
  let tail: Promise<unknown> = Promise.resolve();
  return (change) => {
    const run = tail.then(async () => {
      const next = change(saved);
      await write(next);
      saved = next;
      return next;
    });
    tail = run.catch(() => undefined);
    return run;
  };
}

/** « Autoriser l’accès au Calendrier »: the only path to the macOS prompt. */
export const requestCalendarAccess = (invoke: Invoke) => invoke<CalendarStatus>('calendar_request_access');
