import type { Db } from '../db/open.js';
import type { SettingsReader } from '../tools/types.js';
import { GREETING_FR, GREETING_RECAP_FR } from './phrases.fr.js';
import { recapSettings } from './recap/run.js';
import { endSession, lastSession, reopenSession, sessionStartedBetween, startSession } from './repo.js';
import { epochToLocal, localToEpoch } from './time.js';

/** An absence (sleep, lock) at least this long starts a new session on wake or unlock. */
export const SESSION_GAP_MS = 3 * 3_600_000;

export type PowerState = 'launch' | 'sleep' | 'wake' | 'lock' | 'unlock';
export type SessionStart = { reason: 'launch' | 'return'; firstOfDay: boolean };

const FIRST_NAME_RE = /^[\p{L}][\p{L} '’-]{0,39}$/u;

/** `user.first_name` when it is 1–40 characters shaped like a name; null otherwise. */
export function firstNameSetting(settings: SettingsReader): string | null {
  const v = settings.get('user.first_name');
  return typeof v === 'string' && v.length <= 40 && FIRST_NAME_RE.test(v) ? v : null;
}

const shiftDate = (date: string, days: number) => {
  const t = new Date(`${date}T00:00:00Z`);
  t.setUTCDate(t.getUTCDate() + days);
  return t.toISOString().slice(0, 10);
};

/** Bounds of the local day holding `at`, a day starting at `startsAt` ('HH:MM'). */
function localDay(at: number, startsAt: string, timeZone: string): [number, number] {
  const local = epochToLocal(at, timeZone);
  const date = local.slice(11) < startsAt ? shiftDate(local.slice(0, 10), -1) : local.slice(0, 10);
  return [localToEpoch(`${date}T${startsAt}`, timeZone), localToEpoch(`${shiftDate(date, 1)}T${startsAt}`, timeZone)];
}

/**
 * Sessions from power events, kept in `sessions` (so a brain restart neither greets nor recaps again): `launch` starts
 * one; `sleep`/`lock` end it; `wake`/`unlock` after an absence of at least `SESSION_GAP_MS` start a new one (`return`),
 * a shorter absence reopens it.
 */
export class SessionTracker {
  constructor(
    private readonly deps: {
      db: Db;
      settings: SettingsReader;
      now: () => number;
      timeZone: () => string;
      onSessionStart: (s: SessionStart) => void;
    },
  ) {}

  power(state: PowerState, at: number): void {
    const { db } = this.deps;
    // Never later than our own clock.
    const t = Math.min(at, this.deps.now());
    const last = lastSession(db);
    if (state === 'sleep' || state === 'lock') {
      // The first of lock and sleep is when the absence began.
      if (last) endSession(db, last.id, t);
      return;
    }
    if (state === 'launch') {
      // The same launch, told again to a restarted brain.
      if (sessionStartedBetween(db, t, t + 1)) return;
      // The app stopped without telling when: the session ends where it is known to have run.
      if (last && last.endedAt === null) endSession(db, last.id, last.startedAt);
      return this.begin('launch', t);
    }
    // Wake or unlock: nothing to come back to before a launch, or while the session is open.
    if (!last || last.endedAt === null) return;
    if (t - last.endedAt < SESSION_GAP_MS) return reopenSession(db, last.id);
    this.begin('return', t);
  }

  private begin(reason: SessionStart['reason'], t: number): void {
    const { db, settings, timeZone } = this.deps;
    const [from, to] = localDay(t, recapSettings(settings).dayStartsAt, timeZone());
    const firstOfDay = !sessionStartedBetween(db, from, to);
    startSession(db, t, reason);
    this.deps.onSessionStart({ reason, firstOfDay });
  }
}

/** What a session start says: nothing, the greeting, or the greeting around the morning recap. */
export function sessionPlan(s: SessionStart, settings: SettingsReader): { greet: boolean; recap: boolean } {
  return {
    greet: settings.get('voice.greeting') !== false && (s.reason === 'launch' || s.firstOfDay),
    recap: s.firstOfDay && recapSettings(settings).enabled,
  };
}

/** The greeting card's title and the spoken greeting (with the recap's templates when there is one). */
export function greeting(settings: SettingsReader, at: number, timeZone: string, recapSpoken: string | null): { title: string; spoken: string } {
  const name = firstNameSetting(settings);
  const hour = Number(epochToLocal(at, timeZone).slice(11, 13));
  const title = GREETING_FR(name, hour);
  return { title, spoken: recapSpoken === null ? title : GREETING_RECAP_FR(name, hour, recapSpoken) };
}
